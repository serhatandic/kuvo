//! The stand-in's settings as a box describes them (PROTOCOL.md, "A box's settings"): its
//! sections, each one's page made from the same state its older routes answer from, a row changed
//! from the revision it was read at, and what a row offers done. As a box does, it words every
//! row, says what can't be changed here and why, and turns a stale change down with the page.

use std::hash::{Hash, Hasher};

use serde_json::{Value, json};

use super::Settings;

const OWN_CLOCK: &str = "own-clock";
const ZONES: &[&str] = &["America/Los_Angeles", "America/New_York", "America/Sao_Paulo", "Europe/London", "Europe/Berlin", "Europe/Istanbul", "Asia/Dubai", "Asia/Kolkata", "Asia/Tokyo", "Australia/Sydney", "UTC"];
const WHEN: &[(&str, &str, Option<&str>)] = &[
    ("edit", "Edit files", Some("Changing, creating or deleting files. Plan mode doesn’t, by default.")),
    ("shell", "Run commands", Some("In the terminal.")),
    ("read", "Read files", Some("Files ending in .env ask first unless you allow this.")),
    ("external_directory", "Work outside the project", Some("In folders that aren’t the project’s.")),
    ("webfetch", "Open web pages", None),
    ("websearch", "Search the web", None),
    ("subagent", "Hand work to subagents", None),
    ("skill", "Use skills", None),
];
const EFFECTS: &[(&str, &str)] = &[("allow", "Allow"), ("ask", "Ask First"), ("deny", "Don’t Allow")];

fn zone_title(zone: &str) -> String {
    zone.replace('_', " ").replace('/', " › ")
}

fn engine_default(action: &str) -> &'static str {
    if action == "external_directory" { "ask" } else { "allow" }
}

/// A row with its revision: a hash of what it is and whether it can be changed, never its words.
pub(super) fn row(mut row: Value) -> Value {
    let ids = |list: &Value| -> Vec<Value> { list.as_array().map(|list| list.iter().map(|each| each["id"].clone()).collect()).unwrap_or_default() };
    let items: Vec<Value> = row["items"].as_array().map(|items| items.iter().map(|item| item["revision"].clone()).collect()).unwrap_or_default();
    let can = row.get("can").map(|can| can == &json!(true));
    let what = json!([row["id"], row["kind"], row["value"], row["set"], can, ids(&row["choices"]), ids(&row["actions"]), items]).to_string();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    what.hash(&mut hasher);
    row["revision"] = json!(format!("{:016x}", hasher.finish()));
    row
}

fn refused(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

impl Settings {
    /// What a search finds on its pages, as a box finds it (`kuvo/settings?q=`, the box's
    /// `settings/search.rs`): a section by its own words; then each row and list item with every
    /// word in its own title and line, or in them with its card's and page's titles (at least one
    /// in its own).
    fn found(&self, sections: &Value, query: &str, name: &str, here: bool) -> Vec<Value> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let has_all = |text: &str| !words.is_empty() && words.iter().all(|word| text.to_lowercase().contains(word.as_str()));
        let said = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let row_found = |row: &Value, around: &str| {
            let own = format!("{} {}", said(&row["title"]), said(&row["line"])).to_lowercase();
            !own.trim().is_empty() && words.iter().any(|word| own.contains(word.as_str())) && has_all(&format!("{own} {around}"))
        };
        let mut found = Vec::new();
        for section in sections.as_array().into_iter().flatten().filter(|section| !["archived", "skills", "mcp"].contains(&section["id"].as_str().unwrap_or_default())) {
            let id = said(&section["id"]);
            let keywords = section["keywords"].as_array().into_iter().flatten().map(said).collect::<Vec<_>>().join(" ");
            if has_all(&format!("{} {} {keywords}", said(&section["title"]), said(&section["line"]))) {
                found.push(json!({ "section": id, "title": section["title"], "line": section["line"] }));
            }
            let Some(page) = self.page(&id, name, here) else { continue };
            for group in page["groups"].as_array().into_iter().flatten() {
                let around = format!("{} {}", said(&section["title"]), said(&group["title"]));
                for row in group["rows"].as_array().into_iter().flatten() {
                    let list = format!("{around} {}", said(&row["title"]));
                    let items = row["items"].as_array().into_iter().flatten().map(|item| (item, list.as_str()));
                    for (each, around) in std::iter::once((row, around.as_str())).chain(items) {
                        if row_found(each, around) {
                            let title = [said(&each["title"]), said(&group["title"]), said(&section["title"])].into_iter().find(|title| !title.is_empty()).unwrap_or_else(|| id.clone());
                            let mut one = json!({ "section": id, "row": each["id"], "title": title, "line": each["line"], "group": group["title"] });
                            one.as_object_mut().expect("an object").retain(|_, value| !value.is_null() && value != &json!(""));
                            found.push(one);
                        }
                    }
                }
            }
        }
        found
    }

    /// Its answer to one of `kuvo/settings`' routes; `name` the computer's, `here` whether the
    /// app asking runs beside it.
    pub(super) fn pages_answer(&mut self, method: &str, segments: &[&str], search: Option<&str>, body: &Value, name: &str, here: bool) -> Option<(u16, Value)> {
        let ["kuvo", "settings", rest @ ..] = segments else { return None };
        if let Some(answer) = self.mcp_answer(method, rest, body, name, here) {
            return Some(answer);
        }
        if let Some(answer) = self.agents_answer(method, rest, body) {
            return Some(answer);
        }
        Some(match (method, rest) {
            ("GET", []) if self.pages_down => refused(503, "Kuvo on this computer isn’t answering."),
            ("GET", []) => {
                let mut sections = self.sections();
                if let Some(listed) = sections.as_array_mut() {
                    listed.insert(3.min(listed.len()), Settings::computer_section(name, here));
                }
                match search {
                    // (A box that doesn't search, as the TypeScript one: its sections alone.)
                    Some(_) if self.no_search => (200, json!({ "sections": sections })),
                    Some(query) => {
                        let found = self.found(&sections, query, name, here);
                        (200, json!({ "sections": sections, "found": found }))
                    }
                    None => (200, json!({ "sections": sections })),
                }
            }
            ("GET", [section]) | ("GET", [section, "events"]) => match self.page(section, name, here) {
                Some(page) => (200, page),
                None => refused(404, "This computer has no settings by that name."),
            },
            ("PATCH", [section]) => {
                let (Some(id), Some(was)) = (body["row"].as_str(), body["was"].as_str()) else { return Some(refused(400, "Say which row, and the revision it was read at.")) };
                let Some(page) = self.page(section, name, here) else { return Some(refused(404, "This computer has no settings by that name.")) };
                let Some(at) = find(&page, id) else { return Some(refused(404, "That isn’t on this page now.")) };
                if let Some(why) = at["can"]["why"].as_str() {
                    return Some(refused(403, why));
                }
                if at["revision"] != json!(was) {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                if let Some(refusal) = self.change(section, &at, &body["value"]) {
                    return Some(refusal);
                }
                (200, self.page(section, name, here)?)
            }
            ("POST", [section, id, action, "check"]) => {
                let page = self.page(section, name, here)?;
                let at = find(&page, id)?;
                let offered = at["actions"].as_array().into_iter().flatten().chain(at.get("add"));
                if !offered.into_iter().any(|each| each["id"] == json!(action) && each.get("form").is_some()) {
                    return Some(refused(404, "That isn’t offered now."));
                }
                // Fixed empty-form response: section validation is tested on the service.
                (200, json!({"ready": false, "fields": []}))
            }
            ("POST", [section, id, action]) => {
                let Some(page) = self.page(section, name, here) else { return Some(refused(404, "This computer has no settings by that name.")) };
                let Some(at) = find(&page, id) else { return Some(refused(404, "That isn’t on this page now.")) };
                let Some(offered) = at["actions"].as_array().into_iter().flatten().chain(at.get("add")).find(|each| each["id"] == json!(action)) else { return Some(refused(404, "That isn’t offered now.")) };
                if let Some(why) = offered["can"]["why"].as_str() {
                    return Some(refused(403, why));
                }
                if offered.get("opens").is_some() {
                    return Some(refused(400, "The app opens that itself."));
                }
                if !body["was"].is_string() {
                    return Some(refused(400, "Say the revision it was read at."));
                }
                if offered["form"].get("revision").unwrap_or(&at["revision"]) != &body["was"] {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                self.act(id, action);
                (200, self.page(section, name, here)?)
            }
            _ => return None,
        })
    }

    fn sections(&self) -> Value {
        let mut sections = vec![
            json!({ "id": "clock", "title": "Clock", "group": "General", "icon": "clock", "line": "Your time zone, which bots’ wake-ups and times of day go by.", "keywords": ["time zone", "timezone", "clock", "wake-ups", "schedule", "travel"] }),
            json!({ "id": "instructions", "title": "Instructions for Every Session", "group": "General", "icon": "message", "line": "Given to every coding agent as a session starts.", "keywords": ["instructions", "system prompt", "rules", "every session", "agents.md", "claude.md"] }),
            json!({ "id": "activity", "title": "Activity Card", "group": "General", "icon": "sparkle", "line": "What the card over a conversation shows.", "keywords": ["activity", "card", "context", "wake-ups", "outputs", "subagents", "side chats", "processes"] }),
            json!({ "id": "new-sessions", "title": "New Sessions", "group": "Agents & Tools", "icon": "sparkle", "line": "The agent and thinking a new session starts with on this computer.", "keywords": ["new sessions", "default", "agent", "thinking", "effort", "reasoning"] }),
            json!({ "id": "permissions", "title": "Permissions", "group": "Agents & Tools", "icon": "shield", "line": "The mode new sessions start in and what agents may do without asking.", "keywords": ["mode", "new sessions", "accept edits", "approval", "full access", "ask first", "allow", "don't allow", "also allowed", "other computers", "rules"] }),
            json!({ "id": "browser", "title": "Browser", "group": "System", "icon": "globe", "line": "The browser’s search engine, and offering to save sign-ins.", "keywords": ["search engine", "google", "duckduckgo", "sign-ins", "passwords", "tabs", "never offered"] }),
        ];
        if self.agent_settings.on {
            sections.push(super::agents::Agents::section());
        }
        if self.vault.on {
            sections.push(super::vault::Vault::section());
        }
        // (Servers aren't listed: they're drawn in Marketplace, from `kuvo/settings/mcp`.)
        sections.push(json!({ "id": "advanced", "title": "Advanced", "group": "System", "icon": "sliders", "line": "This computer’s logs, diagnostics to copy, and Reset to Defaults.", "keywords": ["advanced", "logs", "diagnostics", "reset", "defaults"], "tab": "advanced" }));
        sections.extend(self.more_sections.iter().map(|(section, _)| section.clone()));
        Value::Array(sections)
    }

    /// This computer's own section, titled for who asks: "This Mac" to the app beside it.
    fn computer_section(name: &str, here: bool) -> Value {
        json!({ "id": "computer", "title": if here { "This Mac" } else { name }, "group": "System", "icon": "computer", "line": "Whether Kuvo runs here, its version and updates, and what may connect.", "keywords": ["running", "restart", "version", "update", "devices", "connect", "sleep", "awake", "login items", "kuvo helper", "screen recording", "accessibility", "macos"] })
    }

    /// This computer's page, as a Mac's own box describes it (PROTOCOL.md, "A box's settings",
    /// This computer): how it stands, its version, your devices let in, and what macOS allows
    /// the program its agents run under.
    fn computer_page(&self, name: &str, here: bool) -> Value {
        let at = &self.computer;
        let place = if here { "this Mac" } else { name };
        let opens_here = |id: &str, title: &str, address: &str| if here { json!({ "id": id, "title": title, "opens": address }) } else { json!({ "id": id, "title": title, "can": { "why": format!("Open it on {name} itself.") } }) };
        let stops = if at.working { format!("Agents are at work on {place} now: what they’re doing stops.") } else { format!("Nothing is at work on {place} now.") };
        let mut rows = vec![row(json!({
            "id": "state", "title": "Running", "kind": "actions",
            "line": if at.at_login { "Kuvo Helper keeps it running, and starts it at login." } else { "Kuvo Helper keeps it running." },
            "actions": [{ "id": "restart", "title": "Restart…", "confirm": { "title": format!("Restart Kuvo on {place}?"), "body": format!("{stops} Kuvo is back in a moment."), "button": "Restart" } },
                if here { json!({ "id": "stop", "title": "Stop Kuvo Here…", "style": "destructive", "confirm": { "title": format!("Stop Kuvo on {place}?"), "body": format!("{stops} Your other computers and devices can’t reach {place} until Kuvo Helper starts it again, at your next login. Your sessions, settings and files stay."), "button": "Stop Kuvo" } }) }
                else { json!({ "id": "stop", "title": "Stop Kuvo Here…", "can": { "why": format!("Stop it on {name} itself.") } }) }],
        }))];
        let mut update = json!({ "id": "update", "title": if at.ready.is_some() { "Update Now" } else { "Check Now" } });
        if at.working {
            update["confirm"] = json!({ "title": format!("Update Kuvo on {place} now?"), "body": format!("{stops} A newer version, if there is one, installs now."), "button": "Update Now" });
        }
        rows.push(match (&at.updating, &at.ready) {
            (true, _) => row(json!({ "id": "version", "title": format!("Kuvo Code {}", at.version), "line": "A newer version is being installed.", "kind": "status", "busy": "Updating…" })),
            (_, Some(ready)) => row(json!({ "id": "version", "title": format!("Kuvo Code {ready} is ready"), "line": "It installs when nothing’s at work, or now.", "kind": "actions", "value": ready, "actions": [update] })),
            _ => row(json!({ "id": "version", "title": format!("Kuvo Code {}", at.version), "line": "Up to date. It updates itself when nothing’s at work.", "kind": "actions", "value": at.version, "actions": [update] })),
        });
        let mut devices = json!({ "id": "devices", "title": "Let my devices connect", "line": format!("Your other computers reach {place}, end to end encrypted."), "kind": "switch", "value": at.devices, "can": true });
        if !here {
            devices["can"] = json!({ "why": format!("Change it in Kuvo Code on {name} itself.") });
        } else if at.devices {
            devices["confirm"] = json!({ "title": "Stop letting your devices connect?", "body": format!("Kuvo Code on your other computers can’t reach {place} until you turn this on again."), "button": "Turn Off" });
        }
        rows.push(row(devices));
        let mut groups = vec![json!({ "id": "computer", "rows": rows })];
        // (As a Mac's box keeps its Mac awake while agents work.)
        if here {
            let line = if at.working { "Awake now: agents are at work. The display can still sleep." } else { "Only while agents work. The display can still sleep." };
            let mut battery = json!({ "id": "awake-on-battery", "title": "Also on battery", "line": "Off: only while it’s plugged in.", "kind": "switch", "value": true, "can": true });
            if !at.keeps_awake {
                battery["can"] = json!({ "why": "Keep it awake while agents work first." });
            }
            groups.push(json!({ "id": "awake", "title": "While Agents Work", "rows": [row(json!({ "id": "keep-awake", "title": format!("Keep {place} awake while agents work"), "line": line, "kind": "switch", "value": at.keeps_awake, "can": true })), row(battery)] }));
        }
        let permissions = &at.permissions;
        if permissions.applies {
            let mut allows = vec![if at.at_login {
                row(json!({ "id": "login-items", "title": "Login Items", "line": format!("Kuvo starts when you log in to {place}."), "kind": "status", "value": "On" }))
            } else {
                row(json!({ "id": "login-items", "title": "Login Items", "line": format!("Off, so Kuvo on {place} doesn’t start at login."), "tone": "warning", "kind": "actions", "value": "Off", "actions": [opens_here("open-login-items", "Open Login Items", "x-apple.systempreferences:com.apple.LoginItems-Settings.extension")] }))
            }];
            for (id, title, pane, allowed, is_for, not) in [
                ("screenRecording", "Screen Recording", "Privacy_ScreenCapture", permissions.screen_recording, "For agents that look at the screen.", "Not allowed. Agents can’t look at the screen."),
                ("accessibility", "Accessibility", "Privacy_Accessibility", permissions.accessibility, "For agents that click and type in other apps.", "Not allowed. Agents can’t click or type in other apps."),
                ("fullDiskAccess", "Files", "Privacy_AllFiles", permissions.full_disk_access, "For agents that work with your files anywhere on this Mac.", "Not allowed. Agents may be blocked from opening protected files."),
            ] {
                let row_id = format!("allows-{id}");
                allows.push(if !permissions.known {
                    row(json!({ "id": row_id, "title": title, "line": format!("Kuvo Helper hasn’t said yet. {is_for}"), "kind": "status", "value": "Not known yet" }))
                } else if allowed {
                    row(json!({ "id": row_id, "title": title, "line": is_for, "kind": "status", "value": "Allowed" }))
                } else {
                    row(json!({ "id": row_id, "title": title, "line": not, "tone": "warning", "kind": "actions", "value": "Not allowed", "actions": [opens_here(&format!("open-{id}"), "Open System Settings", &crate::stand_in::permissions::settings_pane(pane))] }))
                });
            }
            groups.push(json!({ "id": "macos", "title": "What macOS Allows Kuvo Helper", "note": "Kuvo Helper is the program your agents run under. Only you allow these, in System Settings.", "rows": allows }));
        }
        json!({ "id": "computer", "title": if here { "This Mac" } else { name }, "groups": groups })
    }

    fn page(&self, section: &str, name: &str, here: bool) -> Option<Value> {
        match section {
            "clock" => Some(self.clock(name)),
            "instructions" => Some(self.instructions_page()),
            "new-sessions" => Some(self.new_sessions_page()),
            "advanced" => Some(Self::advanced_page(name, here)),
            "permissions" => Some(self.permissions(name, here)),
            "browser" => Some(self.browser_page()),
            "computer" => Some(self.computer_page(name, here)),
            // (An older box keeps the card's switches on its Conversations page, and has no Activity Card page.)
            "activity" if self.activity_older => None,
            "conversations" if self.activity_older => Some(json!({ "id": "conversations", "title": "Conversations", "groups": [self.activity_card()] })),
            "activity" => Some(json!({ "id": "activity", "title": "Activity Card", "groups": [self.activity_card()] })),
            other => self.more_sections.iter().find(|(section, _)| section["id"] == json!(other)).map(|(_, page)| stamped(page.clone())),
        }
    }

    /// The activity card's switches, as a box keeps them: what's live and Outputs until chosen.
    fn activity_card(&self) -> Value {
        const SECTIONS: [(&str, &str, bool); 7] = [("context", "Context", true), ("wake-ups", "Wake-ups & Watches", true), ("outputs", "Outputs", true), ("sessions", "Sessions", true), ("subagents", "Subagents", true), ("side-chats", "Side chats", false), ("processes", "Processes", true)];
        let rows: Vec<Value> = SECTIONS.iter().map(|(id, title, shown)| {
            row(json!({ "id": format!("activity-{id}"), "title": title, "kind": "switch", "value": self.activity_card.get(*id).copied().unwrap_or(*shown), "can": true }))
        }).collect();
        json!({ "id": "activity-card", "title": "Activity Card", "note": "What the card over a conversation shows.", "rows": rows })
    }

    /// As a box describes it (`kuvo_setup`'s instructions page): one text, setup-wide.
    fn instructions_page(&self) -> Value {
        json!({ "id": "instructions", "title": "Instructions for Every Session", "groups": [{ "id": "instructions", "title": "Instructions for Every Session", "note": "Given to every coding agent as a session starts.",
            "rows": [row(json!({ "id": "instructions", "title": "", "kind": "text", "value": self.instructions, "lines": { "min": 4, "max": 16 }, "placeholder": "Answer in Turkish. Use pnpm, never npm.", "can": true }))] }] })
    }

    /// As a box describes it (`kuvo_services`' Advanced): logs opened here, diagnostics, reset.
    fn advanced_page(name: &str, here: bool) -> Value {
        let opens = |id: &str, title: &str, address: &str| if here { json!({ "id": id, "title": title, "opens": address }) } else { json!({ "id": id, "title": title, "can": { "why": format!("Open it on {name} itself.") } }) };
        json!({ "id": "advanced", "title": "Advanced", "groups": [
            { "id": "files", "rows": [
                row(json!({ "id": "logs-folder", "title": "Logs", "line": "~/.kuvo-code/run", "kind": "actions", "actions": [opens("show", "Show Logs", "file:///Users/sam/.kuvo-code/run/")] })),
            ] },
            { "id": "diagnostics", "title": "When Something’s Wrong", "rows": [row(json!({ "id": "diagnostics", "title": "Diagnostics", "line": "Versions and what runs here, to send with a problem you report. Never your names, files or sessions.", "kind": "actions",
                "actions": [{ "id": "copy", "title": "Copy Diagnostics", "copies": "Kuvo Code 1.4.0\nMac · macos aarch64\nBox: Rust, 212 features\nEngine: running\nSetup: the main computer of 3" }] }))] },
            { "id": "reset", "title": "Reset", "rows": [row(json!({ "id": "reset", "title": "Reset to defaults", "line": "What these pages keep for this Mac alone goes back to how it starts.", "kind": "actions",
                "actions": [{ "id": "reset", "title": "Reset to Defaults…", "style": "destructive", "confirm": { "title": "Reset this Mac’s settings to their defaults?", "body": "New sessions’ agent, thinking and mode, when conversations are summarized, Clean Up’s age and whether coding agents update themselves go back to how they start. Your sessions, sign-ins, keys, projects, worktrees and what’s the same on all your computers stay.", "button": "Reset" } }] }))] },
        ] })
    }

    /// As a box describes it (`kuvo_services`' New Sessions): agent and thinking.
    fn new_sessions_page(&self) -> Value {
        let agents = [("automatic", "Automatic"), ("opencode", "OpenCode"), ("claude-code", "Claude Code"), ("codex-cli", "Codex"), ("cursor", "Cursor"), ("grok-cli", "Grok"), ("antigravity", "Antigravity")];
        let thinking = [("automatic", "The Model’s Own"), ("low", "Low"), ("medium", "Medium"), ("high", "High"), ("highest", "The Most It Offers")];
        let choices = |all: &[(&str, &str)]| all.iter().map(|(id, title)| json!({ "id": id, "title": title })).collect::<Vec<_>>();
        json!({ "id": "new-sessions", "title": "New Sessions", "groups": [{ "id": "new-sessions", "title": "New Sessions", "note": "For a session started on this computer with nothing else picked. Its model is the one in Models.", "rows": [
            row(json!({ "id": "agent", "title": "Agent", "line": "The coding agent a new session starts on. Automatic: the one your model for new sessions runs on.", "kind": "choice", "value": self.new_agent,
                "choices": agents.iter().map(|(id, title)| if *id == "automatic" { json!({ "id": id, "title": title }) } else { json!({ "id": id, "title": title, "mark": id }) }).collect::<Vec<_>>(), "can": true })),
            row(json!({ "id": "thinking", "title": "Thinking", "line": "How hard its model thinks, where the model offers that level.", "kind": "choice", "value": self.new_thinking, "choices": choices(&thinking), "can": true })),
        ] }] })
    }

    fn clock(&self, name: &str) -> Value {
        let mut choices: Vec<Value> = ZONES.iter().map(|zone| json!({ "id": zone, "title": zone_title(zone) })).collect();
        let line = match &self.zone {
            Some(_) => "Bots’ wake-ups and times of day go by it.".to_owned(),
            None => {
                choices.insert(0, json!({ "id": OWN_CLOCK, "title": format!("{name}’s clock ({})", zone_title("Europe/Istanbul")) }));
                format!("None set yet: {name} goes by its own clock.")
            }
        };
        let value = self.zone.clone().unwrap_or_else(|| OWN_CLOCK.to_owned());
        json!({ "id": "clock", "title": "Clock", "groups": [{ "id": "clock", "title": "Clock", "rows": [row(json!({ "id": "time-zone", "title": "Time zone", "line": line, "kind": "choice", "value": value, "choices": choices, "can": true }))] }] })
    }

    fn permissions(&self, name: &str, here: bool) -> Value {
        let approval = &self.approval;
        // The mode new sessions start in, picked here or in a conversation's mode menu (Full
        // Access offered once it's confirmed in one).
        let full = approval["fullAccess"] == json!(true);
        let mode = match approval["default"].as_str() {
            Some("acceptEdits") => "acceptEdits",
            Some("fullAccess") if full => "fullAccess",
            _ => "askFirst",
        };
        let mut modes = vec![json!({ "id": "askFirst", "title": "Ask First" }), json!({ "id": "acceptEdits", "title": "Accept Edits" })];
        if full {
            modes.push(json!({ "id": "fullAccess", "title": "Full Access" }));
        }
        let line = if full { "Picking another in a conversation’s mode menu changes it too." } else { "Picking another in a conversation’s mode menu changes it too. Full Access is offered once you’ve confirmed it in one." };
        let mut rows = vec![row(json!({ "id": "default-mode", "title": "New sessions start in", "line": line, "kind": "choice", "value": mode, "choices": modes, "can": true }))];
        for (side, words) in [("engine", "the engine"), ("agents", "the coding agents")] {
            let held = &approval["auto"][side]["held"];
            if held.is_object() {
                rows.push(row(json!({ "id": format!("auto-held-{side}"), "title": format!("Auto, for {words}"), "line": held["why"].as_str().or(held["reason"].as_str()).unwrap_or_default(), "tone": "warning", "kind": "status", "value": "Held" })));
            }
        }
        if let Some(other) = approval["otherComputers"].as_bool() {
            rows.push(row(json!({ "id": "other-computers", "title": "Let your other computers start work here", "line": format!("Their bots and agents can start sessions on {name}."), "kind": "switch", "value": other, "can": true })));
        }
        let when: Vec<Value> = WHEN
            .iter()
            .map(|(id, title, line)| {
                let own = self.when.get(*id).cloned();
                let default = engine_default(id);
                let mut choices: Vec<Value> = EFFECTS.iter().map(|(effect, name)| if *effect == default { json!({ "id": effect, "title": format!("{name} (Default)") }) } else { json!({ "id": effect, "title": name }) }).collect();
                if let Some(own) = own.as_deref().filter(|own| !EFFECTS.iter().any(|(effect, _)| effect == own)) {
                    choices.push(json!({ "id": own, "title": "Set by a Newer Engine" }));
                }
                let mut made = json!({ "id": format!("when-{id}"), "title": title, "kind": "choice", "value": own.unwrap_or_else(|| default.to_owned()), "choices": choices, "can": true });
                if let Some(line) = line {
                    made["line"] = json!(line);
                }
                row(made)
            })
            .collect();
        let sandbox = &self.sandbox;
        let needs_you = sandbox["needsYou"] == json!(true);
        let mut sandbox_row = json!({ "id": "sandbox", "title": "Sandbox", "kind": "status", "value": if sandbox["on"] == json!(true) { "On" } else { "Off" },
            "line": if needs_you { sandbox["why"].as_str().unwrap_or_default().to_owned() } else { "Agents’ commands here run in it.".to_owned() } });
        if needs_you {
            sandbox_row["tone"] = json!("warning");
            if let (Some(action), Some(title)) = (sandbox["action"].as_str(), sandbox["actionLabel"].as_str()) {
                let offered = if sandbox["route"].is_string() {
                    let mut offered = json!({ "id": action, "title": title });
                    if action == "restartEngine" && title.ends_with('…') {
                        offered["confirm"] = json!({ "title": format!("Restart {name}’s engine?"), "body": "What agents are doing there now stops. Commands run in the sandbox once it’s back.", "button": "Restart Engine" });
                    }
                    Some(offered)
                } else if sandbox["opensHere"] == json!(true) && !here {
                    Some(json!({ "id": action, "title": title, "can": { "why": format!("Open Software Update on {name} itself.") } }))
                } else {
                    sandbox["opens"].as_str().map(|opens| json!({ "id": action, "title": title, "opens": opens }))
                };
                if let Some(offered) = offered {
                    sandbox_row["kind"] = json!("actions");
                    sandbox_row["actions"] = json!([offered]);
                }
            }
        }
        let items: Vec<Value> = self
            .allowed
            .iter()
            .map(|rule| {
                let whose = rule["owner"]["name"].as_str().map(|owner| format!(" · for {owner}")).unwrap_or_default();
                let line = if rule["gone"] == json!(true) { format!("Gone from this computer{whose}") } else { format!("Can write{whose}") };
                row(json!({ "id": format!("allowed-{}", rule["id"].as_str().unwrap_or_default()), "title": rule["path"], "line": line, "kind": "actions", "actions": [{ "id": "remove", "title": "Remove" }] }))
            })
            .collect();
        json!({ "id": "permissions", "title": "Permissions",
            "groups": [
                { "id": "approval", "title": "Approval", "rows": rows },
                { "id": "when", "title": "When the Agent Wants To", "note": "For every session and mode. Don’t Allow holds even in Full Access. Codex, Cursor, Grok and Antigravity may read files without asking.", "rows": when },
                { "id": "sandbox", "title": "Sandbox", "rows": [row(sandbox_row)] },
                { "id": "allowed", "rows": [row(json!({ "id": "allowed", "title": "Also Allowed", "line": "Folders agents’ commands may write in besides their own. Choosing Always on a stopped command’s card adds one.", "kind": "list", "items": items, "empty": "Nothing else is allowed yet." }))] },
            ],
            "notes": [{ "words": "Rules for particular commands or files, approvals saved with Always, and blocks aren’t on this page yet.", "tone": "quiet" }] })
    }

    fn browser_page(&self) -> Value {
        let settings = &self.browser;
        let never: Vec<Value> = settings["never"]
            .as_array()
            .map(|never| never.iter().filter_map(Value::as_str).map(|host| row(json!({ "id": format!("never-{host}"), "title": host, "kind": "actions", "actions": [{ "id": "offer-again", "title": "Offer Again" }] }))).collect())
            .unwrap_or_default();
        json!({ "id": "browser", "title": "Browser", "groups": [
            { "id": "browser", "rows": [
                row(json!({ "id": "search-engine", "title": "Search engine", "line": "For anything typed in the address field that isn’t an address.", "kind": "choice", "value": settings["searchEngine"], "choices": settings["searchEngines"], "can": true })),
                row(json!({ "id": "tidies", "title": "Close agents’ tabs you haven’t looked at", "line": "An hour after an agent last used one, so tabs don’t pile up.", "kind": "switch", "value": settings["tidiesAgentTabs"] == json!(true), "can": true })),
                row(json!({ "id": "offers", "title": "Offer to save sign-ins", "line": "When you sign in to a site in the browser.", "kind": "switch", "value": settings["offersToSave"] == json!(true), "can": true })),
            ] },
            { "id": "never", "rows": [row(json!({ "id": "never", "title": "Never Offered", "line": "Sites you said Never to when it offered to save a sign-in.", "kind": "list", "empty": "None yet.", "items": never }))] },
        ] })
    }

    /// A row's change, kept as its older route keeps it; a refusal where the value doesn't fit.
    fn change(&mut self, section: &str, at: &Value, value: &Value) -> Option<(u16, Value)> {
        let id = at["id"].as_str().unwrap_or_default();
        let fits_choice = || at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| &choice["id"] == value));
        match (section, id) {
            ("clock", "time-zone") => {
                if !fits_choice() {
                    return Some(refused(400, "That isn’t a time zone this computer knows."));
                }
                if value != &json!(OWN_CLOCK) {
                    self.zone = value.as_str().map(str::to_owned);
                }
            }
            ("new-sessions", which) if matches!(which, "agent" | "thinking") => {
                if !fits_choice() {
                    return Some(refused(400, "Pick one of its choices."));
                }
                let picked = value.as_str().unwrap_or_default().to_owned();
                if which == "agent" { self.new_agent = picked } else { self.new_thinking = picked }
            }
            ("permissions", "default-mode") => {
                if !fits_choice() {
                    return Some(refused(400, "Pick one of its choices."));
                }
                self.approval["default"] = value.clone();
            }
            ("instructions", "instructions") => match value.as_str() {
                Some(text) if text.trim().chars().count() <= 20_000 => self.instructions = text.trim().to_owned(),
                Some(_) => return Some(refused(400, "They're too long: keep them under 20,000 characters.")),
                None => return Some(refused(400, "Give them as text.")),
            },
            ("permissions", "other-computers") => match value.as_bool() {
                Some(allowed) => self.approval["otherComputers"] = json!(allowed),
                None => return Some(refused(400, "A switch is on or off.")),
            },
            ("permissions", when) if when.starts_with("when-") => {
                if !fits_choice() {
                    return Some(refused(400, "That isn’t one of its choices."));
                }
                let action = &when[5..];
                match value.as_str() {
                    Some(effect) if effect != engine_default(action) => self.when.insert(action.to_owned(), effect.to_owned()),
                    _ => self.when.remove(action),
                };
            }
            ("browser", "search-engine") => {
                if !fits_choice() {
                    return Some(refused(400, "That isn’t a search engine the browser knows."));
                }
                self.browser["searchEngine"] = value.clone();
            }
            ("computer", "keep-awake") => match value.as_bool() {
                Some(on) => self.computer.keeps_awake = on,
                None => return Some(refused(400, "Say true or false.")),
            },
            ("computer", "devices") => match value.as_bool() {
                Some(on) => self.computer.devices = on,
                None => return Some(refused(400, "A switch is on or off.")),
            },
            ("activity" | "conversations", card) if card.starts_with("activity-") => match value.as_bool() {
                Some(on) => {
                    self.activity_card.insert(card["activity-".len()..].to_owned(), on);
                }
                None => return Some(refused(400, "Send true or false.")),
            },
            ("browser", "tidies" | "offers") => {
                if !value.is_boolean() {
                    return Some(refused(400, "A switch is on or off."));
                }
                self.browser[if id == "tidies" { "tidiesAgentTabs" } else { "offersToSave" }] = value.clone();
            }
            // A section a test added: the value is kept as it's given (a secret's, only that one is set).
            _ => {
                for (_, page) in &mut self.more_sections {
                    if page["id"] != json!(section) {
                        continue;
                    }
                    for group in page["groups"].as_array_mut().into_iter().flatten() {
                        for each in group["rows"].as_array_mut().into_iter().flatten() {
                            if each["id"] == json!(id) {
                                if each["kind"] == json!("secret") {
                                    each["set"] = json!(!value.is_null());
                                } else {
                                    each["value"] = value.clone();
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn act(&mut self, id: &str, action: &str) {
        if let (Some(rule), "remove") = (id.strip_prefix("allowed-"), action) {
            self.allowed.retain(|each| each["id"] != json!(rule));
        }
        if let (Some(host), "offer-again") = (id.strip_prefix("never-"), action)
            && let Some(never) = self.browser["never"].as_array_mut()
        {
            never.retain(|each| each != &json!(host));
        }
        match (id, action) {
            ("state", "restart") => self.computer.restarted += 1,
            // (Update Now: the newer version is what it has from then on.)
            ("version", "update") => {
                self.computer.asked_to_update += 1;
                if let Some(ready) = self.computer.ready.take() {
                    self.computer.version = ready;
                }
            }
            _ => {}
        }
        // (The sandbox's own buttons check it again, which changes nothing here.)
    }
}

/// A page a test added, each row given its revision.
fn stamped(mut page: Value) -> Value {
    for group in page["groups"].as_array_mut().into_iter().flatten() {
        for each in group["rows"].as_array_mut().into_iter().flatten() {
            for item in each.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten() {
                *item = row(item.take());
            }
            for offered in each.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(form) = offered.get_mut("form") { *form = row(form.take()); }
            }
            if let Some(form) = each.get_mut("add").and_then(|add| add.get_mut("form")) { *form = row(form.take()); }
            *each = row(each.take());
        }
    }
    page
}

/// A page's row by id, a list's items too.
fn find(page: &Value, id: &str) -> Option<Value> {
    page["groups"].as_array()?.iter().flat_map(|group| group["rows"].as_array().into_iter().flatten()).flat_map(|row| std::iter::once(row).chain(row["items"].as_array().into_iter().flatten())).find(|row| row["id"] == json!(id)).cloned()
}
