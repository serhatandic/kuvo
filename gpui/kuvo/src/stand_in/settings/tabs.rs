//! A computer's Settings tabs, each answered whole (`settings.tabs`), as the box answers them
//! (`box/crates/kuvo_services/src/settings/tabs.rs`, `model_settings.rs`): its sections read
//! together, and Accounts, Models and Usage described as pages, built from the stand-in's own raw
//! COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
//! routes as the box builds them from its own. Off unless a test turns it on (an older box's
//! settings otherwise); a test can hold the tabs' answers back, as a slow computer does.

use std::sync::{Condvar, Mutex};

use kuvo_box::Result;
use kuvo_box::transport::{Request, Response};
use serde_json::{Value, json};

use crate::stand_in::{Seen, StandIn, answer, decoded};

/// Whether its box answers whole tabs, and whether their answers are held back for now.
#[derive(Default)]
pub struct Tabs {
    pub on: bool,
    pub held: bool,
}

/// The tabs' switch, and what lets held answers go.
#[derive(Default)]
pub struct Gate {
    pub tabs: Mutex<Tabs>,
    pub released: Condvar,
}

/// Each tab's sections, in order, as the box has them.
const TABS: &[(&str, &[&str])] = &[
    ("overview", &["computer"]),
    ("accounts", &["accounts", "usage"]),
    ("agents", &["models", "new-sessions", "conversations", "agents"]),
    ("permissions", &["permissions"]),
    ("projects", &["git", "worktrees"]),
    ("browser", &["browser"]),
    ("vault", &["vault"]),
    ("storage", &["storage"]),
    ("advanced", &["advanced"]),
];

/// Accounts, Models and Usage in `kuvo/settings`: the sections it describes besides the rest.
const DESCRIBED: &[(&str, &str, &str, &str, &str)] = &[
    ("accounts", "Accounts", "user", "accounts", "Coding agents and providers, and how each is signed in."),
    ("models", "Models", "sparkle", "agents", "The models new sessions, titles and subagents use."),
    ("usage", "Usage", "bell", "accounts", "Notices when a limit is close."),
];

impl StandIn {
    /// Its box answers whole tabs from now on (and describes Accounts, Models and Usage).
    pub fn settings_tabs(&self, on: bool) {
        self.inner.gate.tabs.lock().unwrap().on = on;
    }

    /// Its tabs' answers are held back (a computer slow to answer), or let go.
    pub fn hold_settings_tabs(&self, held: bool) {
        self.inner.gate.tabs.lock().unwrap().held = held;
        self.inner.gate.released.notify_all();
    }

    fn tabs_on(&self) -> bool {
        self.inner.gate.tabs.lock().unwrap().on
    }

    /// A route of its own, read as the box reads its own: its answer, and nothing kept of the ask.
    fn inside(&self, request: Request) -> Value {
        let seen = self.state().seen.len();
        let read = self.route(&request);
        self.state().seen.truncate(seen);
        match read {
            Ok(response) if response.is_success() => serde_json::from_slice(&response.body).unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    /// A tab's route, or a described section's, where whole tabs are on.
    pub(crate) fn tabs_route(&self, request: &Request) -> Option<Result<Response>> {
        if !self.tabs_on() {
            return None;
        }
        let route = request.route();
        let segments: Vec<&str> = route.split('/').collect();
        let method = request.method.as_str();
        let body = request.body.clone().unwrap_or(Value::Null);
        let note = |this: &StandIn| this.state().seen.push(Seen { method: method.into(), path: request.path.clone(), body: request.body.clone() });
        match (method, segments.as_slice()) {
            ("GET", ["kuvo", "settings"]) => {
                let read = self.route(request);
                Some(read.map(|response| {
                    let mut said: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
                    if let Some(sections) = said["sections"].as_array_mut() {
                        for (id, title, icon, tab, line) in DESCRIBED {
                            sections.push(json!({ "id": id, "title": title, "icon": icon, "group": "", "line": line, "keywords": [], "tab": tab }));
                        }
                    }
                    Response { body: serde_json::to_vec(&said).unwrap_or_default(), ..response }
                }))
            }
            ("GET", ["kuvo", "settings", "tabs", tab]) => {
                note(self);
                // (Held back: the answer waits, as a slow computer's does.)
                let mut tabs = self.inner.gate.tabs.lock().unwrap();
                while tabs.held {
                    tabs = self.inner.gate.released.wait(tabs).unwrap();
                }
                drop(tabs);
                if self.state().down {
                    return Some(Err(kuvo_box::Error::Unreachable("The computer is away.".into())));
                }
                let tab = decoded(tab);
                let Some((_, sections)) = TABS.iter().find(|(id, _)| *id == tab) else {
                    return Some(answer(404, json!({ "message": "This computer has no settings tab by that name." })));
                };
                let listed = self.inside(Request::get("kuvo/settings"));
                let pages: Vec<Value> = sections
                    .iter()
                    .filter(|id| DESCRIBED.iter().any(|(described, ..)| described == *id) || listed["sections"].as_array().is_some_and(|all| all.iter().any(|section| section["id"] == **id)))
                    .map(|id| self.page(id))
                    .collect();
                Some(answer(200, json!({ "id": tab, "sections": pages, "retryAfter": if tab == "accounts" { 2000 } else { 10000 } })))
            }
            ("GET", ["kuvo", "settings", id @ ("accounts" | "models" | "usage")]) => {
                note(self);
                Some(answer(200, self.page(id)))
            }
            ("PATCH", ["kuvo", "settings", "models"]) => {
                note(self);
                let path: &[&str] = match body["row"].as_str() {
                    Some("new-model") => &["model"],
                    Some("title-model") => &["agents", "title", "model"],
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
            ("POST", ["kuvo", "settings", "accounts", row, action]) => {
                note(self);
                let row = decoded(row);
                let accounts = self.page("accounts");
                let Some(found) = rows(&accounts).find(|each| each["id"] == row.as_str()) else {
                    return Some(answer(404, json!({ "message": "There's no such account." })));
                };
                let id = kuvo_box::paths::segment(found["value"]["id"].as_str().unwrap_or_default());
                let (method, path, sent) = match *action {
                    "install" => ("POST", format!("kuvo/agents/api/integration/{id}/install"), Some(json!({}))),
                    "update" => ("POST", format!("kuvo/agents/api/kuvo/updates/{id}"), Some(json!({}))),
                    "rename" => ("PATCH", format!("kuvo/agents/api/kuvo/accounts/{id}"), Some(json!({ "label": body["values"]["label"] }))),
                    "disconnect" => ("POST", format!("kuvo/accounts/{id}/forget"), Some(json!({}))),
                    "remove" => ("DELETE", format!("kuvo/agents/api/kuvo/accounts/{id}"), None),
                    "signOut" => ("POST", format!("kuvo/agents/api/integration/{id}/disconnect"), Some(json!({}))),
                    _ => return Some(answer(404, json!({ "message": "That can't be done here." }))),
                };
                self.inside(Request { method: method.into(), path, headers: Vec::new(), body: sent });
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

    fn accounts_page(&self) -> Value {
        let catalog = self.inside(Request::get("kuvo/accounts/catalog?layout=rows&deferVersions=1"));
        let mut groups = Vec::new();
        let agents = catalog["agents"].as_array().cloned().unwrap_or_default();
        let (listed, removed): (Vec<Value>, Vec<Value>) = agents.into_iter().partition(|entry| entry["section"] != "addCodingAgent");
        let mut coding: Vec<Value> = listed.iter().map(|entry| account_row(entry, "agents")).collect();
        if let Some(why) = catalog["agentsDown"]["message"].as_str() {
            coding.insert(0, json!({ "id": "coding-agents-unavailable", "title": why, "kind": "status", "tone": "warning", "revision": "r1" }));
        }
        groups.push(json!({ "id": "coding-agents", "title": "Coding Agents", "rows": coding }));
        if !removed.is_empty() {
            groups.push(json!({ "id": "add-agent", "title": "Add a Coding Agent", "rows": removed.iter().map(|entry| account_row(entry, "agents")).collect::<Vec<_>>() }));
        }
        let apart: Vec<Value> = catalog["engine"].as_array().into_iter().flatten().map(|entry| account_row(entry, "engine")).collect();
        if !apart.is_empty() {
            groups.push(json!({ "id": "providers", "title": "Plans and Providers", "rows": apart }));
        }
        if let Some(why) = catalog["engineDown"]["message"].as_str() {
            groups.push(json!({ "id": "engine", "title": "OpenCode’s Providers", "rows": [{ "id": "engine-unavailable", "title": why, "kind": "status", "tone": "warning", "revision": "r1" }] }));
        }
        json!({ "id": "accounts", "title": "Accounts", "groups": groups })
    }

    fn models_page(&self) -> Value {
        let config = self.inside(Request::get("kuvo/config"));
        let offered = self.inside(Request::get("kuvo/models/offered?for=defaults"));
        let choices: Vec<Value> = offered["models"].as_array().into_iter().flatten().filter_map(|model| {
            let (provider, id) = (model["providerID"].as_str()?, model["id"].as_str()?);
            Some(json!({ "id": format!("{provider}/{id}"), "title": model["name"].as_str().unwrap_or(id), "model": { "providerID": provider, "id": id } }))
        }).collect();
        let settings: [(&str, &[&str], &str, &str, &str); 3] = [
            ("new-model", &["model"], "Model for new sessions", "New sessions use the model you picked last; this one is for when there’s none.", "The engine’s choice"),
            ("title-model", &["agents", "title", "model"], "Model for session titles", "A small, fast model is enough for titles.", "The session’s model"),
            ("subagent-model", &["subagent_model"], "Subagents use", "For the parts of a task an agent hands off, in every session here.", "Same as the conversation"),
        ];
        let rows: Vec<Value> = settings.iter().map(|(id, path, title, line, none)| {
            let current = path.iter().fold(&config, |at, key| &at[*key]).as_str().unwrap_or("automatic").to_owned();
            let mut all = vec![json!({ "id": "automatic", "title": none })];
            all.extend(choices.iter().cloned());
            if !all.iter().any(|choice| choice["id"] == current.as_str()) {
                all.push(json!({ "id": current, "title": current }));
            }
            let words = all.iter().find(|choice| choice["id"] == current.as_str()).and_then(|choice| choice["title"].as_str()).unwrap_or(&current).to_owned();
            json!({ "id": id, "title": title, "line": line, "kind": "choice", "value": current, "choices": all, "can": true, "words": words, "revision": format!("{id}-{current}") })
        }).collect();
        json!({ "id": "models", "title": "Models", "groups": [{ "id": "defaults", "title": "Defaults", "rows": rows }] })
    }

    fn usage_page(&self) -> Value {
        let usage = self.inside(Request::get("kuvo/agents/api/kuvo/usage/settings"));
        let data = &usage["data"];
        let notices = [
            ("underTenPercent", "Almost Out", "When a limit drops below 10% left."),
            ("healthyToClose", "Cutting It Close", "When a limit is on pace to end with little left."),
            ("closeToRunningOut", "Will Run Out", "When a limit is on pace to run out before it starts over."),
        ];
        let rows: Vec<Value> = notices.iter().map(|(id, title, line)| match data["settings"]["notifications"][*id].as_bool() {
            Some(on) => json!({ "id": id, "title": title, "line": line, "kind": "switch", "value": on, "can": true, "revision": format!("{id}-{on}") }),
            None => json!({ "id": id, "title": title, "line": "Couldn’t read this setting.", "kind": "status", "tone": "warning", "revision": "r1" }),
        }).collect();
        let name = self.state().name();
        json!({ "id": "usage", "title": "Usage", "groups": [{ "id": "notices", "title": "Notices", "note": format!("Sent by {name}, to every app that connects to it."), "rows": rows }] })
    }
}

/// Every row of a page, a group's in turn.
fn rows(page: &Value) -> impl Iterator<Item = &Value> {
    page["groups"].as_array().into_iter().flatten().flat_map(|group| group["rows"].as_array().into_iter().flatten())
}

/// An account as a described row, as the box writes it (`model_settings::account_row`).
fn account_row(entry: &Value, fallback_side: &str) -> Value {
    let id = entry["id"].as_str().unwrap_or_default();
    let name = entry["name"].as_str().unwrap_or_default();
    let side = entry["side"].as_str().unwrap_or(fallback_side);
    let update = &entry["metadata"]["programUpdate"];
    let version = update["version"].as_str().or_else(|| entry["metadata"]["version"].as_str());
    let offered: Vec<&Value> = entry["actions"].as_array().into_iter().flatten().filter(|_| entry["state"] != "unchecked").collect();
    let mut others = offered.iter().filter(|action| action["id"] != "update");
    let more = entry["state"] == "signedIn" && others.next().is_some_and(|first| first["confirm"].is_null() || others.next().is_some());
    let actions: Vec<Value> = offered.iter().map(|action| {
        let act = action["id"].as_str().unwrap_or_default();
        let menu = (more && act != "update") || (act == "remove" && entry["added"] != true);
        let mut title = action["label"].as_str().unwrap_or_default().to_owned();
        if menu && (!action["confirm"].is_null() || matches!(act, "signIn" | "signInAgain" | "addAnother" | "rename")) && !title.ends_with('…') {
            title.push('…');
        }
        let busy = match act {
            "install" => "Installing…", "update" => "Starting update…", "disconnect" => "Disconnecting…",
            "signOut" => "Signing out…", "remove" => "Removing…", "rename" => "Renaming…", _ => "Signing in…",
        };
        let mut said = json!({ "id": act, "title": title, "placement": if menu { "menu" } else { "button" },
            "style": if matches!(act, "disconnect" | "signOut" | "remove") { "destructive" } else { "default" }, "busyWords": busy });
        if matches!(act, "signIn" | "signInAgain" | "addAnother") {
            said["accountAction"] = json!({ "kind": if act == "addAnother" && side == "agents" { "addAccount" } else { "signIn" }, "account": id, "side": side, "name": name,
                "label": entry["metadata"]["accountLabel"].as_str().unwrap_or(name), "sheetTitle": action["sheetTitle"] });
        }
        if act == "rename" {
            said["form"] = json!({ "title": format!("Rename {name}"), "submit": "Rename", "fields": [{ "id": "label", "title": "Name", "kind": "text", "value": entry["metadata"]["accountLabel"].as_str().unwrap_or(name) }] });
        }
        if let Some(confirm) = action.get("confirm").filter(|confirm| confirm.is_object()) {
            said["confirm"] = json!({ "title": confirm["title"], "body": confirm["message"], "button": confirm["label"] });
        }
        said
    }).collect();
    let mut row = json!({ "id": format!("account-{side}-{id}"), "title": name, "line": entry["line"], "kind": "actions", "actions": actions,
        "value": { "id": id, "side": side, "state": entry["state"], "label": entry["metadata"]["accountLabel"] }, "revision": format!("{id}-{}", entry["state"]) });
    if let Some(mark) = entry.get("service") {
        row["mark"] = mark.clone();
    }
    if matches!(entry["state"].as_str(), Some("ended" | "problem")) {
        row["tone"] = json!("warning");
    }
    if update["state"] == "failed" {
        row["notice"] = json!({ "words": format!("Couldn’t update {name}"), "tone": "warning" });
    } else if update["state"] == "updating" {
        row["busy"] = json!("Updating…");
    }
    if let Some(version) = version.filter(|_| side == "agents" && entry["added"] != true) {
        row["versionWords"] = json!(version);
    }
    row
}
