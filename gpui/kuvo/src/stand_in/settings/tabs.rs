//! A computer's Settings tabs, each answered whole (`settings.tabs`), as the box answers them
//! (`box/crates/kuvo_services/src/settings/tabs.rs`, `model_settings.rs`): its sections read
//! together, and Models and Usage described as pages, built from the stand-in's own raw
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
    legacy: Option<String>,
    waiting: Vec<(Request, async_channel::Sender<Result<Response>>)>,
}

/// Each tab's sections, in order, as the box has them.
const TABS: &[(&str, &[&str])] = &[
    ("overview", &["computer"]),
    ("accounts", &["accounts", "usage"]),
    ("agents", &["conversations"]),
    ("projects", &["worktrees"]),
    ("vault", &["vault"]),
    ("storage", &["storage"]),
    ("advanced", &["advanced"]),
];

/// The sections drawn on no tab: on a topic, or elsewhere in the app.
const OFF_TABS: &[&str] = &["clock", "instructions", "activity", "models", "new-sessions", "agents", "browser", "permissions", "archived", "skills", "mcp", "every-account"];

/// Accounts (each computer's own, as a box tells older apps) and Usage in `kuvo/settings`:
/// the sections it describes besides the rest.
const DESCRIBED: &[(&str, &str, &str, Option<&str>, &str)] = &[
    ("accounts", "Accounts", "user", Some("accounts"), "Coding agents and providers, and how each is signed in."),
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

    /// The tabs asked for and held back now, each as often as it was asked for.
    pub fn settings_tabs_held(&self) -> Vec<String> {
        let gate = self.inner.gate.0.lock().unwrap();
        gate.waiting.iter().map(|(request, _)| request.path.clone()).collect()
    }

    /// What a held tab's answer comes by, once it's let go.
    pub(crate) fn tab_later(&self, request: &Request) -> Option<async_channel::Receiver<Result<Response>>> {
        let mut gate = self.inner.gate.0.lock().unwrap();
        let route = request.route();
        if !gate.held || !route.starts_with("kuvo/settings/tabs/") {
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
            "install" => ("POST", format!("kuvo/agents/api/integration/{id}/install"), Some(json!({}))),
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
                Some(answer(200, json!({ "id": tab, "sections": pages, "retryAfter": 10000 })))
            }
            ("GET", ["kuvo", "settings", "usage"]) => {
                note(self);
                Some(answer(200, self.page("usage")))
            }
            // (Their words need the models offered, which only this whole box knows.)
            ("GET", ["kuvo", "settings", id @ ("models" | "new-sessions")] | ["kuvo", "settings", id @ ("models" | "new-sessions"), "events"]) if !self.state().settings.pages_down => {
                note(self);
                Some(answer(200, self.page(id)))
            }
            ("PATCH", ["kuvo", "settings", id @ ("models" | "new-sessions")]) => {
                note(self);
                let page = self.page(id);
                let Some(at) = rows(&page).find(|row| row["id"] == body["row"]).cloned() else { return Some(answer(404, json!({ "message": "There's no such setting." }))) };
                if at["revision"] != body["was"] {
                    return Some(answer(409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                if let Some(why) = at["can"]["why"].as_str() {
                    return Some(answer(403, json!({ "message": why })));
                }
                if body["row"] == "archive"
                    && let Some(why) = self.state().settings.archive_refused.clone()
                {
                    return Some(answer(503, json!({ "message": why })));
                }
                self.state().settings.choose(body["row"].as_str().unwrap_or_default(), &body["value"]);
                Some(answer(200, self.page(id)))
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
            _ => None,
        }
    }

    /// A section's page, as the box reads it inside a tab.
    fn page(&self, id: &str) -> Value {
        let mut page = match id {
            "models" | "new-sessions" => self.choices_page(id),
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

    fn choices_page(&self, id: &str) -> Value {
        let offered = self.asked(Request::get("kuvo/models/offered?for=defaults")).ok();
        let state = self.state();
        let mut page = state.settings.choices_page(id, offered.as_ref());
        if let Some((why, sign_in)) = &state.suggestions_stopped
            && let Some(row) = kuvo_protocol::settings_pages::rows_mut(&mut page).find(|row| row["id"] == kuvo_protocol::settings_pages::models::SUGGESTIONS.id)
        {
            row["notice"] = json!({ "words": why, "tone": "warning" });
            if let Some(sign_in) = sign_in {
                row["actions"] = json!([sign_in]);
            }
        }
        state.settings.everywhere_said(id, &mut page);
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
