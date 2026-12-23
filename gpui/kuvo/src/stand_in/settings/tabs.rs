//! A computer's Settings tabs, each answered whole (`settings.tabs`), as the box answers them
//! (`box/crates/kuvo_services/src/settings/tabs.rs`, `model_settings.rs`): its sections read
//! together, and Accounts, Models and Usage described as pages, built from the stand-in's own raw
//! routes as the box builds them from its own. A test can hold the tabs' answers back, as a slow
//! computer does.

use std::sync::Mutex;

use kuvo_box::Result;
use kuvo_box::transport::{Request, Response};
use serde_json::{Value, json};

use crate::stand_in::{Seen, StandIn, answer, decoded};

/// The tabs' answers held back for now, and who waits for each.
#[derive(Default)]
pub struct Gate(Mutex<Held>);

#[derive(Default)]
struct Held {
    held: bool,
    /// Installing an agent for its sign-in never ends.
    installs: bool,
    legacy: Option<String>,
    waiting: Vec<(Request, async_channel::Sender<Result<Response>>)>,
}

/// Each tab's sections, in order, as the box has them.
const TABS: &[(&str, &[&str])] = &[
    ("overview", &["computer"]),
    ("accounts", &["accounts", "usage"]),
    ("agents", &["conversations"]),
    ("permissions", &["permissions"]),
    ("projects", &["worktrees"]),
    ("vault", &["vault"]),
    ("storage", &["storage"]),
    ("advanced", &["advanced"]),
];

/// The sections drawn on no tab: on a topic, or elsewhere in the app.
const OFF_TABS: &[&str] = &["clock", "instructions", "activity", "models", "new-sessions", "git", "agents", "browser", "rules", "archived", "skills", "mcp", "every-account"];

/// Accounts, Models and Usage in `kuvo/settings`: the sections it describes besides the rest.
const DESCRIBED: &[(&str, &str, &str, Option<&str>, &str)] = &[
    ("accounts", "Accounts", "user", Some("accounts"), "Coding agents and providers, and how each is signed in."),
    ("models", "Models", "sparkle", None, "Models used by default, on every computer."),
    ("usage", "Usage", "bell", Some("accounts"), "Notices when a limit is close."),
];

impl StandIn {
    pub fn old_timeout_once(&self, tab:&str) {
        self.inner.gate.0.lock().unwrap().legacy=Some(tab.to_owned());
    }

    /// Its tabs' answers are held back (a computer slow to answer), or let go.
    pub fn hold_settings_tabs(&self, held: bool) {
        let waiting = {
            let mut gate = self.inner.gate.0.lock().unwrap();
            gate.held = held;
            if held { Vec::new() } else { std::mem::take(&mut gate.waiting) }
        };
        for (request, waits) in waiting.into_iter().filter(|(_, waits)| !waits.is_closed()) {
            let _ = waits.try_send(kuvo_box::transport::Transport::send(self, &request));
        }
    }

    /// An agent being installed for its sign-in goes on being installed.
    pub fn hold_installs(&self) {
        self.inner.gate.0.lock().unwrap().installs = true;
    }

    /// The tabs asked for and held back now, each as often as it was asked for.
    pub fn settings_tabs_held(&self) -> Vec<String> {
        let gate = self.inner.gate.0.lock().unwrap();
        gate.waiting.iter().map(|(request, _)| request.path.clone()).collect()
    }

    /// What a held tab's answer comes by, once it's let go.
    pub(crate) fn tab_later(&self, request: &Request) -> Option<async_channel::Receiver<Result<Response>>> {
        let mut gate = self.inner.gate.0.lock().unwrap();
        let route = request.route();
        if !(gate.held && route.starts_with("kuvo/settings/tabs/") || gate.installs && route.starts_with("kuvo/settings/every-account/add-account/")) {
            return None;
        }
        let (waits, later) = async_channel::bounded(1);
        gate.waiting.push((request.clone(), waits));
        Some(later)
    }

    /// A route of its own, read as the box reads its own: its answer, and nothing kept of the ask.
    fn inside(&self, request: Request) -> Value {
        self.asked(request).unwrap_or(Value::Null)
    }

    /// As `inside`, or the words of its refusal where it's turned down (none: `None`).
    pub(super) fn asked(&self, request: Request) -> std::result::Result<Value, Option<String>> {
        self.answered(request).map_err(|(_, why)| why)
    }

    /// As `asked`, a refusal with its status (a computer that didn't answer: 502).
    fn answered(&self, request: Request) -> std::result::Result<Value, (u16, Option<String>)> {
        let seen = self.state().seen.len();
        let read = self.route(&request);
        self.state().seen.truncate(seen);
        match read {
            Ok(response) if response.is_success() => Ok(serde_json::from_slice(&response.body).unwrap_or(Value::Null)),
            Ok(response) => Err((response.status, serde_json::from_slice::<Value>(&response.body).ok().and_then(|said| said["message"].as_str().filter(|words| !words.is_empty()).map(str::to_owned)))),
            Err(_) => Err((502, None)),
        }
    }

    /// One of an account's actions done here, by the routes the box does it by. Turned down, or not
    /// installed: the box's refusal, in the words it was given.
    pub(super) fn account_change(&self, action: &str, account: Option<&str>, label: &Value) -> std::result::Result<(), (u16, Option<String>)> {
        let id = kuvo_box::paths::segment(account.unwrap_or_default());
        let (method, path, sent) = match action {
            "startAgents" => ("POST", "kuvo/agents/start".into(), Some(json!({}))),
            "checkUpdates" => ("POST", "kuvo/agents/check-updates".into(), Some(account.map_or(json!({}), |id| json!({ "provider": id })))),
            "earlyOn" | "earlyOff" | "goBack" => {
                let what = match action { "earlyOn" => "on", "earlyOff" => "off", _ => "back" };
                ("POST", "kuvo/agents/early-versions".into(), Some(json!({ "provider": account, "do": what })))
            }
            "updateAll" => ("POST", "kuvo/agents/api/kuvo/updates".into(), Some(json!({}))),
            "install" => ("POST", format!("kuvo/agents/api/integration/{id}/install"), Some(json!({}))),
            "update" => ("POST", format!("kuvo/agents/api/kuvo/updates/{id}"), Some(json!({}))),
            "rename" if label.as_str().is_none_or(|label| label.trim().is_empty()) => return Err((400, Some("Give the account a name.".into()))),
            "rename" => ("PATCH", format!("kuvo/agents/api/kuvo/accounts/{id}"), Some(json!({ "label": label }))),
            "disconnect" => ("POST", format!("kuvo/accounts/{id}/forget"), Some(json!({}))),
            "remove" => ("DELETE", format!("kuvo/agents/api/kuvo/accounts/{id}"), None),
            "signOut" => ("POST", format!("kuvo/agents/api/integration/{id}/disconnect"), Some(json!({}))),
            _ => return Err((404, Some("That can't be done here.".into()))),
        };
        let done = self.answered(Request { method: method.into(), path, headers: Vec::new(), body: sent })?;
        if action == "install" && done["data"]["installed"] != true {
            return Err((502, Some(done["data"]["message"].as_str().unwrap_or("It couldn’t be installed.").to_owned())));
        }
        Ok(())
    }

    /// A tab's route, or a described section's.
    pub(crate) fn tabs_route(&self, request: &Request) -> Option<Result<Response>> {
        let route = request.route();
        let segments: Vec<&str> = route.split('/').collect();
        let method = request.method.as_str();
        let body = request.body.clone().unwrap_or(Value::Null);
        let note = |this: &StandIn| this.state().seen.push(Seen { method: method.into(), path: request.path.clone(), body: request.body.clone() });
        if let Some(answer) = self.every_account_route(method, segments.as_slice(), &body) {
            note(self);
            return Some(answer);
        }
        match (method, segments.as_slice()) {
            ("GET", ["kuvo", "settings"]) => {
                let read = self.route(request);
                Some(read.map(|response| {
                    if !response.is_success() {
                        return response;
                    }
                    let mut said: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
                    if let Some(sections) = said["sections"].as_array_mut() {
                        for (id, title, icon, tab, line) in DESCRIBED {
                            let mut section = json!({ "id": id, "title": title, "icon": icon, "group": "", "line": line, "keywords": [] });
                            if let Some(tab) = tab {
                                section["tab"] = json!(tab);
                            }
                            sections.push(section);
                        }
                    }
                    Response { body: serde_json::to_vec(&said).unwrap_or_default(), ..response }
                }))
            }
            // (Followed, a tab is answered once as it stands, as a section's events are.)
            ("GET", ["kuvo", "settings", "tabs", tab] | ["kuvo", "settings", "tabs", tab, "events"]) => {
                note(self);
                if self.state().down {
                    return Some(Err(kuvo_box::Error::Unreachable("The computer is away.".into())));
                }
                let tab = decoded(tab);
                if !TABS.iter().any(|(id, _)| *id == tab) {
                    return Some(answer(404, json!({ "message": "This computer has no settings tab by that name." })));
                }
                let tab = tab.as_str();
                let listed = self.inside(Request::get("kuvo/settings"));
                let listed: Vec<&Value> = listed["sections"].as_array().into_iter().flatten().collect();
                // Each section on the tab its listing names (a newer box's may name another, or one
                // this box hasn't: Advanced), else on its own.
                let placed = |id: &str| {
                    let given = listed.iter().find(|section| section["id"] == id).and_then(|section| section["tab"].as_str());
                    match given {
                        Some(given) if TABS.iter().any(|(each, _)| *each == given) => given,
                        Some(_) => "advanced",
                        None => TABS.iter().find(|(_, all)| all.contains(&id)).map_or("advanced", |(each, _)| each),
                    }
                };
                let known = |id: &str| DESCRIBED.iter().any(|(described, ..)| *described == id) || listed.iter().any(|section| section["id"] == id);
                let mut ids: Vec<&str> = TABS.iter().flat_map(|(_, all)| all.iter().copied()).filter(|id| known(id) && placed(id) == tab).collect();
                // (A test's own sections, after the box's.)
                ids.extend(listed.iter().filter_map(|section| section["id"].as_str()).filter(|id| !TABS.iter().any(|(_, all)| all.contains(id)) && !OFF_TABS.contains(id) && placed(id) == tab));
                let mut pages: Vec<Value> = ids.into_iter().map(|id| self.page(id)).collect();
                let mut gate = self.inner.gate.0.lock().unwrap();
                if gate.legacy.as_deref() == Some(tab) && let Some(page)=pages.first_mut() {
                    gate.legacy=None;
                    page["timedOut"]=json!(true);
                    page["groups"]=json!([]);
                    page["notes"]=json!([{"words":"Legacy deadline","tone":"warning"}]);
                }
                Some(answer(200, json!({ "id": tab, "sections": pages, "retryAfter": if tab == "accounts" { 2000 } else { 10000 } })))
            }
            ("GET", ["kuvo", "settings", id @ ("accounts" | "models" | "usage")]) => {
                note(self);
                Some(answer(200, self.page(id)))
            }
            // (Its words need the models offered, which only this whole box knows.)
            ("GET" | "PATCH", ["kuvo", "settings", "new-sessions"]) => Some(self.route(request).map(|response| match serde_json::from_slice(&response.body) {
                Ok(page) => Response { body: serde_json::to_vec(&self.with_start(page)).unwrap_or_default(), ..response },
                Err(_) => response,
            })),
            ("PATCH", ["kuvo", "settings", "models"]) => {
                note(self);
                let path: &[&str] = match body["row"].as_str() {
                    Some("new-model") => &["model"],
                    Some("title-model") => &["agents", "title", "model"],
                    Some("suggestion-model") => &["suggestion_model"],
                    Some("subagent-model") => &["subagent_model"],
                    _ => return Some(answer(404, json!({ "message": "There's no such setting." }))),
                };
                let value = if body["value"] == "automatic" { Value::Null } else { body["value"].clone() };
                let config = self.inside(Request::get("kuvo/config"));
                let was = path.iter().fold(&config, |at, key| &at[*key]).clone();
                self.inside(Request { method: "PATCH".into(), path: "kuvo/config".into(), headers: Vec::new(), body: Some(json!({ "changes": [{ "path": path, "value": value, "was": was }] })) });
                Some(answer(200, self.page("models")))
            }
            ("PATCH", ["kuvo", "settings", "usage"]) => {
                note(self);
                let usage = self.inside(Request::get("kuvo/agents/api/kuvo/usage/settings"));
                let mut notifications = usage["data"]["settings"]["notifications"].clone();
                let Some(row) = body["row"].as_str().filter(|row| notifications.get(*row).is_some()) else {
                    return Some(answer(404, json!({ "message": "There's no such setting." })));
                };
                notifications[row] = body["value"].clone();
                let based = usage["data"]["versions"]["notifications"].clone();
                self.inside(Request { method: "PUT".into(), path: "kuvo/agents/api/kuvo/usage/settings".into(), headers: Vec::new(), body: Some(json!({ "notifications": notifications, "based": { "notifications": based } })) });
                Some(answer(200, self.page("usage")))
            }
            // (A form's values checked as they're typed: Accounts' are ready as they are, as the
            // box says of every section that checks nothing of its own.)
            ("POST", ["kuvo", "settings", "accounts", row, action, "check"]) => {
                note(self);
                let (row, action) = (decoded(row), decoded(action));
                let accounts = self.page("accounts");
                let offered = rows(&accounts).find(|each| each["id"] == row.as_str()).and_then(|each| each["actions"].as_array()?.iter().find(|act| act["id"] == action.as_str() && act.get("form").is_some()).cloned());
                Some(match offered {
                    Some(_) => answer(200, json!({ "fields": [], "ready": true })),
                    None => answer(404, json!({ "message": "That has no form to check." })),
                })
            }
            ("POST", ["kuvo", "settings", "accounts", row, action]) => {
                note(self);
                let row = decoded(row);
                let accounts = self.page("accounts");
                let Some(found) = rows(&accounts).find(|each| each["id"] == row.as_str()) else {
                    return Some(answer(404, json!({ "message": "There's no such account." })));
                };
                if let Err((status, why)) = self.account_change(action, found["value"]["id"].as_str(), &body["values"]["label"]) {
                    return Some(answer(status, json!({ "message": why.unwrap_or_else(|| "That couldn’t be done.".into()) })));
                }
                let mut page = self.page("accounts");
                // (Installed: on to its sign-in, where the row offers one now.)
                let next = rows(&page).find(|each| each["id"] == row.as_str()).and_then(|each| each["actions"].as_array()?.iter().find(|act| act["id"] == "signIn" && act["accountAction"].is_object()).cloned());
                if let Some(next) = next.filter(|_| *action == "install") {
                    page["nextAction"] = json!({ "row": row, "action": next["id"] });
                }
                Some(answer(200, page))
            }
            _ => None,
        }
    }

    /// A section's page, as the box reads it inside a tab.
    fn page(&self, id: &str) -> Value {
        let mut page = match id {
            "accounts" => self.accounts_page(),
            "models" => self.models_page(),
            "new-sessions" => self.with_start(self.inside(Request::get("kuvo/settings/new-sessions"))),
            "usage" => self.usage_page(),
            _ => self.inside(Request::get(format!("kuvo/settings/{id}"))),
        };
        // (Each action carries the revision it's sent with, as in a whole tab.)
        for group in page.get_mut("groups").and_then(Value::as_array_mut).into_iter().flatten() {
            for row in group.get_mut("rows").and_then(Value::as_array_mut).into_iter().flatten() {
                let revision = row.get("revision").cloned().unwrap_or(Value::Null);
                for action in row.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten() {
                    action["was"] = revision.clone();
                }
            }
        }
        page
    }

    /// New Sessions' page, with what they start with as the box says it.
    fn with_start(&self, mut page: Value) -> Value {
        if page["groups"][0]["note"].is_string() {
            let offered = self.inside(Request::get("kuvo/models/offered"));
            page["groups"][0]["note"] = json!(kuvo_protocol::settings_pages::new_sessions::start_note(&offered));
        }
        page
    }

    fn accounts_page(&self) -> Value {
        let catalog = match self.asked(Request::get("kuvo/accounts/catalog?layout=rows&deferVersions=1")) {
            Ok(catalog) => catalog,
            Err(why) => return json!({ "id": "accounts", "title": "Accounts", "groups": [unavailable("coding-agents", "Coding Agents", &why.unwrap_or_else(|| "Accounts couldn’t be read.".into()))] }),
        };
        let mut page = kuvo_protocol::settings_pages::accounts::page(&catalog, !self.state().elsewhere);
        for row in kuvo_protocol::settings_pages::rows_mut(&mut page) {
            row["revision"] = json!(format!("{}-{}", row["id"], row["value"]["state"]));
        }
        page
    }

    fn models_page(&self) -> Value {
        let config = match self.asked(Request::get("kuvo/config")) {
            Ok(config) => config,
            Err(why) => return json!({ "id": "models", "title": "Models", "groups": [unavailable("defaults", "Defaults", &why.unwrap_or_else(|| "Settings couldn’t be read.".into()))] }),
        };
        let offered = self.asked(Request::get("kuvo/models/offered?for=defaults")).ok();
        // (The level new sessions think at, where one's picked: said beside the model for them.)
        let thinking = self.inside(Request::get("kuvo/settings/new-sessions"));
        let thinking = rows(&thinking).find(|row| row["id"] == "thinking").and_then(|row| row["value"].as_str()).filter(|level| *level != kuvo_protocol::settings_pages::new_sessions::AUTOMATIC).map(kuvo_protocol::settings_pages::new_sessions::thinking_title);
        let offered = offered.unwrap_or(Value::Null);
        let choices = kuvo_protocol::settings_pages::model_choices(&offered);
        let settings: [(&str, &[&str], &str, &str, &str); 4] = [
            ("new-model", &["model"], "Default model", "", "The engine’s choice"),
            ("title-model", &["agents", "title", "model"], "Model for session titles", "A small, fast model is enough for titles.", "The session’s model"),
            ("subagent-model", &["subagent_model"], "Subagents use", "For the parts of a task an agent hands off.", "Same as the conversation"),
            ("suggestion-model", &["suggestion_model"], "Suggest what to write next", "Recent messages go to the model you pick. Each suggestion uses a little of its plan.", "Off"),
        ];
        let (stopped, none_here) = { let state = self.state(); (state.suggestions_stopped.clone(), state.no_suggestions) };
        let rows: Vec<Value> = settings.iter().filter(|(id, ..)| !(none_here && *id == "suggestion-model")).map(|(id, path, title, line, none)| {
            let raw = path.iter().fold(&config, |at, key| &at[*key]);
            let current = raw.as_str().unwrap_or("automatic").to_owned();
            let can = if offered["known"]["engine"] != true && offered["known"]["agents"] != true { json!({ "why": "The models offered couldn’t be read." }) } else if !raw.is_null() && !raw.is_string() { json!({ "why": "This model is set in the settings file." }) } else { json!(true) };
            let mut all = vec![json!({ "id": "automatic", "title": none })];
            all.extend(choices.iter().cloned());
            if !all.iter().any(|choice| choice["id"] == current.as_str()) {
                all.push(json!({ "id": current, "title": current }));
            }
            let mut words = all.iter().find(|choice| choice["id"] == current.as_str()).and_then(|choice| choice["title"].as_str()).unwrap_or(&current).to_owned();
            if let Some(level) = thinking.as_ref().filter(|_| *id == "new-model" && current != "automatic") {
                words = format!("{words} · {level}");
            }
            let mut row = json!({ "id": id, "title": title, "kind": "choice", "value": current, "choices": all, "can": can, "words": words, "revision": format!("{id}-{current}") });
            if !line.is_empty() {
                row["line"] = json!(line);
            }
            if let Some((why, sign_in)) = stopped.as_ref().filter(|_| *id == "suggestion-model") {
                row["notice"] = json!({ "words": why, "tone": "warning" });
                if let Some(sign_in) = sign_in {
                    row["actions"] = json!([sign_in]);
                }
            }
            row
        }).collect();
        let mut page = json!({ "id": "models", "title": "Models", "groups": [{ "id": "defaults", "title": "Defaults", "rows": rows }] });
        self.state().settings.everywhere_said("models", &mut page);
        page
    }

    fn usage_page(&self) -> Value {
        let usage = match self.asked(Request::get("kuvo/agents/api/kuvo/usage/settings")) {
            Ok(usage) => usage,
            Err(why) => return json!({ "id": "usage", "title": "Usage", "groups": [unavailable("notices", "Notices", &why.unwrap_or_else(|| "Usage notices couldn’t be read.".into()))] }),
        };
        let data = &usage["data"];
        let notices = [
            ("underTenPercent", "Almost Out", "When a limit drops below 10% left."),
        ];
        let rows: Vec<Value> = notices.iter().map(|(id, title, line)| match data["settings"]["notifications"][*id].as_bool() {
            Some(on) => json!({ "id": id, "title": title, "line": line, "kind": "switch", "value": on, "can": true, "revision": format!("{id}-{on}") }),
            None => json!({ "id": id, "title": title, "line": "Couldn’t read this setting.", "kind": "status", "tone": "warning", "revision": "r1" }),
        }).collect();
        let name = self.state().name();
        let mut groups = vec![json!({ "id": "notices", "title": "Notices", "note": format!("Sent by {name}, to every app that connects to it."), "rows": rows })];
        let more = self.state().settings.usage_groups.clone();
        groups.extend(more);
        json!({ "id": "usage", "title": "Usage", "groups": groups })
    }
}

/// A card saying why what it's for couldn't be read, as the box words it (`model_settings::unavailable`).
fn unavailable(id: &str, title: &str, words: &str) -> Value {
    json!({ "id": id, "title": title, "rows": [{ "id": format!("{id}-unavailable"), "title": words, "kind": "status", "tone": "warning", "revision": "r1" }] })
}

/// Every row of a page, a group's in turn.
fn rows(page: &Value) -> impl Iterator<Item = &Value> {
    page["groups"].as_array().into_iter().flatten().flat_map(|group| group["rows"].as_array().into_iter().flatten())
}
