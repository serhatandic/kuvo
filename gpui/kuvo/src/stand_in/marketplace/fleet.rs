//! The Marketplace's integrations signed in on each computer, as a box with
//! `marketplace.remote-sign-in` and `marketplace.sign-in-all` says it (#5457): every computer's
//! sign-in with the box's own words and actions, Sign In on All walking the computers in turn, a
//! returning computer's reminder, a scoped remove and a rename. Nothing real is reached: a sign-in
//! finishes when a test says so.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::Market;

/// Which computers the made-up setup has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// This computer alone.
    One,
    /// This one and Studio Mini.
    Two,
    /// This one, Studio Mini and hetzner.
    Three,
    /// The same, with hetzner away.
    ThreeOneAway,
    /// The same, with hetzner on a Kuvo from before sign-ins were kept per computer.
    ThreeOneOld,
    /// This Mac, hetzner, lokum, mini-local (a Kuvo from before) and MacBook Air (away).
    Five,
}

pub(super) struct Pc {
    key: String,
    name: String,
    here: bool,
    away: bool,
    old: bool,
}

/// Sign in on all, walking the computers in turn.
struct Flow {
    attempt: String,
    app: String,
    order: Vec<String>,
    at: usize,
    skipped: HashSet<String>,
    /// The page being waited on: its attempt, and the computer it's for.
    current: Option<(String, String)>,
    state: &'static str,
}

#[derive(Default)]
pub(super) struct Fleet {
    pcs: Vec<Pc>,
    /// What a test or an action made of one computer's sign-in: (app, computer) → state.
    states: HashMap<(String, String), &'static str>,
    removed_here: HashSet<String>,
    /// Each page handed out: attempt → (app, computer).
    attempts: HashMap<String, (String, String)>,
    flow: Option<Flow>,
    returned: Vec<String>,
    later: HashSet<String>,
    next: usize,
}

fn pc(key: &str, name: &str, here: bool) -> Pc {
    Pc { key: key.into(), name: name.into(), here, away: false, old: false }
}

fn list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Market {
    /// Turns the box into one that keeps each computer's sign-in, over these computers.
    pub fn fleet(&mut self, layout: Layout) {
        let mut pcs = vec![pc("here-key", "This Mac", true)];
        if layout == Layout::Five {
            let mut old = pc("mini-key", "mini-local", false);
            old.old = true;
            let mut away = pc("air-key", "MacBook Air", false);
            away.away = true;
            pcs.extend([pc("hetzner-key", "hetzner", false), pc("lokum-key", "lokum", false), old, away]);
            self.other = Some(("hetzner-key".into(), "hetzner".into()));
            self.fleet = Some(Fleet { pcs, next: 1, ..Fleet::default() });
            return;
        }
        if layout != Layout::One {
            pcs.push(pc("mini-key", "Studio Mini", false));
        }
        if matches!(layout, Layout::Three | Layout::ThreeOneAway | Layout::ThreeOneOld) {
            let mut third = pc("hetzner-key", "hetzner", false);
            third.away = layout == Layout::ThreeOneAway;
            third.old = layout == Layout::ThreeOneOld;
            pcs.push(third);
        }
        self.other = pcs.get(1).map(|other| (other.key.clone(), other.name.clone()));
        self.fleet = Some(Fleet { pcs, next: 1, ..Fleet::default() });
    }

    /// Cloudflare, added as a link of your own that names itself and brings its icon (and not yet
    /// signed in anywhere).
    pub fn add_cloudflare(&mut self) {
        self.apps.push((
            json!({ "id": "cloudflare", "title": "Cloudflare", "category": "", "summary": "Custom MCP server.", "origin": "custom", "auth": "oauth", "url": "https://mcp.cloudflare.com/mcp", "logoRoute": "kuvo/marketplace/apps/cloudflare-docs/logo" }),
            false,
        ));
    }

    pub(super) fn fleet_on(&self) -> bool {
        self.fleet.is_some() && self.integrations
    }

    /// Whether it advertises keeping each computer's sign-in.
    pub fn fleet_advertised(&self) -> bool {
        self.fleet_on()
    }

    /// The computers, as `kuvo/marketplace` lists them.
    pub(crate) fn fleet_computers(&self) -> Option<Vec<Value>> {
        let fleet = self.fleet.as_ref().filter(|_| self.fleet_on())?;
        Some(fleet.pcs.iter().map(|pc| json!({ "key": pc.key, "name": pc.name, "here": pc.here, "available": !pc.away, "integrations": !pc.old })).collect())
    }

    /// One computer's sign-in to an app: set by what was done there, else by what this one has.
    fn sign_in_state(&self, app: &str, pc: &Pc) -> &'static str {
        let Some(fleet) = self.fleet.as_ref() else { return "not-signed-in" };
        if pc.away {
            return "away";
        }
        if pc.old {
            return "cant-keep";
        }
        if let Some(state) = fleet.states.get(&(app.to_owned(), pc.key.clone())) {
            return state;
        }
        if pc.here && self.connected(app) { "signed-in" } else { "not-signed-in" }
    }

    fn sign_in_row(&self, app: &Value, pc: &Pc) -> Value {
        let id = app["id"].as_str().unwrap_or_default();
        let token = app["auth"] == json!("token");
        let state = self.sign_in_state(id, pc);
        let (words, mut line, mut actions): (&str, Option<&str>, Vec<Value>) = match state {
            "signed-in" => ("Signed in", None, vec![json!({ "id": "sign-out", "title": "Sign Out" }), json!({ "id": "sign-in-again", "title": "Sign In Again" })]),
            "not-signed-in" => ("Not signed in", None, vec![json!({ "id": "sign-in", "title": "Sign In" })]),
            "signing-in" => ("Waiting for you in the browser", None, vec![]),
            "refused" => ("Sign-in refused", Some("The service refused the sign-in."), vec![json!({ "id": "try-again", "title": "Try Again" })]),
            "away" => ("Away", Some("You’ll be reminded when this computer is back."), vec![]),
            _ => ("Can’t keep sign-ins yet", Some("Update Kuvo Code on this computer first."), vec![]),
        };
        if token {
            for action in &mut actions {
                if action["id"] == json!("sign-out") {
                    continue;
                }
                if pc.here {
                    action["form"] = json!({ "title": "Sign In", "submit": "Sign In", "fields": [{ "id": "token", "title": "Personal access token", "kind": "password" }] });
                } else {
                    action["enabled"] = json!(false);
                    line = Some("Enter the service’s token on this computer.");
                }
            }
        }
        let mut row = json!({ "computer": pc.key, "name": pc.name, "here": pc.here, "state": state, "words": words, "actions": actions });
        if let Some(line) = line {
            row["line"] = json!(line);
        }
        if self.fleet.as_ref().is_some_and(|fleet| fleet.removed_here.contains(id)) && pc.here {
            row["removedHere"] = json!(true);
        }
        row
    }

    /// What the card of an installed app that asks for a sign-in adds (nothing for one that doesn't).
    pub(super) fn checklist_card(&self, app: &Value, card: &mut Value) {
        let Some(fleet) = self.fleet.as_ref().filter(|_| self.fleet_on()) else { return };
        if app["auth"] == json!("open") {
            return;
        }
        let rows: Vec<Value> = fleet.pcs.iter().map(|pc| self.sign_in_row(app, pc)).collect();
        let count = rows.iter().filter(|row| row["state"] == json!("signed-in")).count();
        let of = rows.len();
        let words = if count == of { "Signed in everywhere".to_owned() } else { format!("Signed in on {count} of {of} computers") };
        let refused = rows.iter().any(|row| row["state"] == json!("refused"));
        let offered = rows.iter().filter(|row| matches!(row["state"].as_str(), Some("not-signed-in" | "refused")) && row["removedHere"] != json!(true)).count();
        card["signedIn"] = json!({ "count": count, "of": of, "words": words });
        card["status"] = json!({ "words": words, "tone": if count == of { "good" } else if refused { "warning" } else { "quiet" } });
        let mut actions = vec![json!({ "id": "remove", "title": "Remove…", "style": "destructive", "scopes": [{ "id": "here", "title": "This computer only" }, { "id": "all", "title": "All computers" }], "defaultScope": "here" })];
        if app["origin"] == json!("custom") {
            actions.push(json!({ "id": "rename", "title": "Rename" }));
        }
        if offered > 0 {
            actions.push(json!({ "id": "sign-in-all", "title": if offered == 1 { "Sign In on 1 Computer".to_owned() } else { format!("Sign In on All {offered}") }, "count": offered }));
        }
        card["checklistActions"] = json!(actions);
        card["signIns"] = json!(rows);
        if app["origin"] == json!("custom") {
            if let Some(host) = app["url"].as_str().and_then(|url| url.strip_prefix("https://")).and_then(|rest| rest.split(['/', '?', '#']).next()) {
                card["host"] = json!(host);
            }
        }
    }

    /// Computers that are back with sign-ins missing, as the browse answer lists them.
    pub(super) fn reminders(&self) -> Vec<Value> {
        let Some(fleet) = self.fleet.as_ref().filter(|_| self.fleet_on()) else { return Vec::new() };
        let mut notices = Vec::new();
        for pc in fleet.pcs.iter().filter(|pc| !pc.here && !pc.away && fleet.returned.contains(&pc.key) && !fleet.later.contains(&pc.key)) {
            let missing: Vec<(&str, &str)> = self
                .apps
                .iter()
                .filter(|(app, _)| app["auth"] != json!("open"))
                .filter(|(app, _)| {
                    let id = app["id"].as_str().unwrap_or_default();
                    let signed = fleet.pcs.iter().filter(|each| self.sign_in_state(id, each) == "signed-in").count();
                    signed > 0 && matches!(self.sign_in_state(id, pc), "not-signed-in" | "refused")
                })
                .map(|(app, _)| (app["id"].as_str().unwrap_or_default(), app["title"].as_str().unwrap_or_default()))
                .collect();
            if missing.is_empty() {
                continue;
            }
            let names: Vec<&str> = missing.iter().map(|(_, title)| *title).collect();
            let words = format!("{} is back. {} {} signed in there yet.", pc.name, list(&names), if missing.len() == 1 { "isn’t" } else { "aren’t" });
            notices.push(json!({
                "computer": pc.key, "name": pc.name, "words": words,
                "integrations": missing.iter().map(|(id, title)| json!({ "id": id, "name": title })).collect::<Vec<_>>(),
                "actions": [{ "id": "sign-in", "title": format!("Sign In on {}", pc.name) }, { "id": "later", "title": "Later" }],
            }));
        }
        notices
    }

    /// A test says the computer is back (it was away): its reminder is raised.
    pub fn computer_back(&mut self, key: &str) {
        if let Some(fleet) = self.fleet.as_mut() {
            if let Some(pc) = fleet.pcs.iter_mut().find(|pc| pc.key == key) {
                pc.away = false;
            }
            fleet.returned.push(key.to_owned());
        }
    }

    /// A test says the sign-in finished on that computer (what its browser page ends with).
    pub fn sign_in_done(&mut self, app: &str, computer: &str) {
        self.mark(app, computer, "signed-in");
    }

    /// A test says the service refused the sign-in on that computer.
    pub fn sign_in_refused(&mut self, app: &str, computer: &str) {
        self.mark(app, computer, "refused");
    }

    fn mark(&mut self, app: &str, computer: &str, state: &'static str) {
        let Some(fleet) = self.fleet.as_mut() else { return };
        let attempts: Vec<String> = fleet.attempts.iter().filter(|(_, (each, on))| each == app && on == computer).map(|(attempt, _)| attempt.clone()).collect();
        fleet.states.insert((app.to_owned(), computer.to_owned()), state);
        let here = fleet.pcs.iter().any(|pc| pc.here && pc.key == computer);
        if state == "signed-in" {
            self.finished.extend(attempts);
        }
        if here {
            if let Some(at) = self.apps.iter().position(|(each, _)| each["id"] == json!(app)) {
                self.apps[at].1 = state == "signed-in";
            }
        }
    }

    /// A page for `computer`: its attempt (token apps have none).
    fn page(&mut self, app: &Value, computer: &str) -> Value {
        let id = app["id"].as_str().unwrap_or_default().to_owned();
        let title = app["title"].as_str().unwrap_or_default().to_owned();
        let fleet = self.fleet.as_mut().expect("a fleet");
        let attempt = format!("attempt-{}", self.next);
        self.next += 1;
        fleet.attempts.insert(attempt.clone(), (id.clone(), computer.to_owned()));
        fleet.states.insert((id.clone(), computer.to_owned()), "signing-in");
        json!({ "attempt": attempt, "opens": format!("https://auth.example.com/{id}/authorize?state={attempt}"), "title": format!("Sign in to {title}"), "callbackLabel": "Paste the address the sign-in page ends on", "submit": "Finish Sign-in" })
    }

    fn flow_answer(&self, app: &str) -> Value {
        let fleet = self.fleet.as_ref().expect("a fleet");
        let flow = fleet.flow.as_ref().expect("a flow");
        let here = fleet.pcs.iter().find(|pc| pc.here).map(|pc| pc.key.clone()).unwrap_or_default();
        let computers: Vec<Value> = fleet
            .pcs
            .iter()
            .map(|pc| {
                let state = match self.sign_in_state(app, pc) {
                    "signed-in" => "connected",
                    "away" => "away",
                    "cant-keep" => "unavailable",
                    other => other,
                };
                let mut row = json!({ "key": pc.key, "name": pc.name, "state": state });
                if flow.skipped.contains(&pc.key) {
                    row["skipped"] = json!(true);
                }
                row
            })
            .collect();
        let mut answer = json!({ "attempt": flow.attempt, "state": flow.state, "computers": computers });
        if let (Some((attempt, computer)), "running") = (flow.current.as_ref(), flow.state) {
            let mut current = json!({ "computer": computer, "callbackComputer": here });
            let page = fleet.attempts.get(attempt).map(|_| json!({ "attempt": attempt, "opens": format!("https://auth.example.com/{app}/authorize?state={attempt}"), "title": format!("Sign in to {}", self.apps.iter().find(|(each, _)| each["id"] == json!(app)).and_then(|(each, _)| each["title"].as_str()).unwrap_or_default()), "callbackLabel": "Paste the address the sign-in page ends on", "submit": "Finish Sign-in" }));
            if !self.apps.iter().any(|(each, _)| each["id"] == json!(app) && each["auth"] == json!("token")) {
                current["signIn"] = page.unwrap_or(Value::Null);
            }
            answer["current"] = current;
        }
        answer
    }

    /// Goes on to the next computer that can sign in, or finishes.
    fn advance(&mut self, app: &Value) {
        let id = app["id"].as_str().unwrap_or_default().to_owned();
        let title = app["title"].as_str().unwrap_or_default().to_owned();
        loop {
            let fleet = self.fleet.as_mut().expect("a fleet");
            let flow = fleet.flow.as_mut().expect("a flow");
            if flow.at >= flow.order.len() {
                flow.state = "finished";
                flow.current = None;
                return;
            }
            let computer = flow.order[flow.at].clone();
            flow.at += 1;
            let pc_state = {
                let pc = self.fleet.as_ref().expect("a fleet").pcs.iter().find(|pc| pc.key == computer).expect("a computer");
                self.sign_in_state(&id, pc)
            };
            if !matches!(pc_state, "not-signed-in" | "refused") {
                continue;
            }
            let token = app["auth"] == json!("token");
            let attempt = if token {
                String::new()
            } else {
                self.page(app, &computer)["attempt"].as_str().unwrap_or_default().to_owned()
            };
            let _ = &title;
            let flow = self.fleet.as_mut().expect("a fleet").flow.as_mut().expect("a flow");
            flow.current = Some((attempt, computer));
            return;
        }
    }

    pub(super) fn fleet_post(&mut self, id: &str, action: &str, body: &Value) -> (u16, Value) {
        let Some(at) = self.apps.iter().position(|(app, _)| app["id"] == json!(id)) else {
            return (409, json!({ "message": "Add the app first." }));
        };
        let app = self.apps[at].0.clone();
        let computer = body["computer"].as_str().unwrap_or_default().to_owned();
        let known = self.fleet.as_ref().is_some_and(|fleet| fleet.pcs.iter().any(|pc| pc.key == computer));
        match action {
            "sign-in" | "sign-in-again" | "try-again" => {
                if !known {
                    return (400, json!({ "message": "Choose a computer in your setup." }));
                }
                if app["auth"] == json!("token") {
                    if !self.fleet.as_ref().is_some_and(|fleet| fleet.pcs.iter().any(|pc| pc.here && pc.key == computer)) {
                        return (409, json!({ "message": "Enter the service’s token on that computer." }));
                    }
                    if body["token"].as_str().is_none_or(|token| token.len() < 4) {
                        return (400, json!({ "message": "Enter the personal access token issued by the service." }));
                    }
                    self.mark(id, &computer, "signed-in");
                    return (200, json!({ "connection": "ready", "problems": [] }));
                }
                (200, self.page(&app, &computer))
            }
            "sign-out" => {
                self.mark(id, &computer, "not-signed-in");
                (200, json!({ "connection": "sign-in", "problems": [] }))
            }
            "finish" if known || computer.is_empty() => {
                let attempt = body["attempt"].as_str().unwrap_or_default().to_owned();
                let Some((app_id, on)) = self.fleet.as_ref().and_then(|fleet| fleet.attempts.get(&attempt).cloned()) else {
                    return (404, json!({ "message": "That sign-in has ended. Start again." }));
                };
                self.mark(&app_id, &on, "signed-in");
                (200, json!({ "connection": "ready", "problems": [] }))
            }
            "cancel" => {
                let attempt = body["attempt"].as_str().unwrap_or_default().to_owned();
                if let Some((app_id, on)) = self.fleet.as_mut().and_then(|fleet| fleet.attempts.remove(&attempt)) {
                    if self.sign_in_state(&app_id, self.fleet.as_ref().and_then(|fleet| fleet.pcs.iter().find(|pc| pc.key == on)).expect("a computer")) == "signing-in" {
                        self.fleet.as_mut().expect("a fleet").states.insert((app_id, on), "not-signed-in");
                    }
                }
                (200, json!({ "state": "cancelled" }))
            }
            "rename" => {
                let name = body["name"].as_str().map(str::trim).unwrap_or_default();
                if name.is_empty() {
                    return (400, json!({ "message": "Give it a name." }));
                }
                self.apps[at].0["title"] = json!(name);
                (200, json!({ "name": name }))
            }
            "remove" => match body["scope"].as_str() {
                Some("all") => {
                    self.apps.remove(at);
                    (200, json!({ "installed": false, "problems": [] }))
                }
                Some("here") => {
                    if let Some(fleet) = self.fleet.as_mut() {
                        fleet.removed_here.insert(id.to_owned());
                    }
                    self.mark(id, "here-key", "not-signed-in");
                    (200, json!({ "installed": true, "problems": [] }))
                }
                _ => (400, json!({ "message": "Choose where to remove the integration." })),
            },
            "sign-in-all" => {
                let attempt_id = body["attempt"].as_str().unwrap_or_default().to_owned();
                match body["action"].as_str() {
                    Some("start") => {
                        // (A new start collects fresh statuses: a page left open is no longer waited on.)
                        if let Some(fleet) = self.fleet.as_mut() {
                            for state in fleet.states.iter_mut().filter(|((each, _), state)| each == id && **state == "signing-in").map(|(_, state)| state) {
                                *state = "not-signed-in";
                            }
                        }
                        let order: Vec<String> = self.fleet.as_ref().expect("a fleet").pcs.iter().filter(|pc| matches!(self.sign_in_state(id, pc), "not-signed-in" | "refused")).map(|pc| pc.key.clone()).collect();
                        let fleet = self.fleet.as_mut().expect("a fleet");
                        let attempt = format!("all-{}", fleet.next);
                        fleet.next += 1;
                        fleet.flow = Some(Flow { attempt, app: id.to_owned(), order, at: 0, skipped: HashSet::new(), current: None, state: "running" });
                        self.advance(&app);
                        (200, self.flow_answer(id))
                    }
                    Some(step @ ("next" | "skip" | "cancel")) => {
                        let Some(flow) = self.fleet.as_ref().and_then(|fleet| fleet.flow.as_ref()).filter(|flow| flow.attempt == attempt_id && flow.app == id) else {
                            return (404, json!({ "message": "That sign-in has ended. Start again." }));
                        };
                        let current = flow.current.clone();
                        match step {
                            "cancel" => {
                                if let Some((attempt, on)) = current {
                                    self.fleet.as_mut().expect("a fleet").states.insert((id.to_owned(), on), "not-signed-in");
                                    self.fleet.as_mut().expect("a fleet").attempts.remove(&attempt);
                                }
                                let flow = self.fleet.as_mut().and_then(|fleet| fleet.flow.as_mut()).expect("a flow");
                                flow.state = "cancelled";
                                flow.current = None;
                            }
                            "skip" => {
                                if let Some((attempt, on)) = current {
                                    let fleet = self.fleet.as_mut().expect("a fleet");
                                    fleet.states.insert((id.to_owned(), on.clone()), "not-signed-in");
                                    fleet.attempts.remove(&attempt);
                                    fleet.flow.as_mut().expect("a flow").skipped.insert(on);
                                }
                                self.advance(&app);
                            }
                            _ => {
                                let done = current.as_ref().is_none_or(|(_, on)| {
                                    let pc = self.fleet.as_ref().expect("a fleet").pcs.iter().find(|pc| &pc.key == on).expect("a computer");
                                    self.sign_in_state(id, pc) == "signed-in"
                                });
                                if done {
                                    self.advance(&app);
                                }
                            }
                        }
                        (200, self.flow_answer(id))
                    }
                    _ => (400, json!({ "message": "Choose what to do next." })),
                }
            }
            _ => (404, json!({ "message": "There’s no Marketplace item here." })),
        }
    }

    pub(super) fn dismiss_reminder(&mut self, computer: &str) -> (u16, Value) {
        match self.fleet.as_mut() {
            Some(fleet) if fleet.returned.iter().any(|each| each == computer) => {
                fleet.later.insert(computer.to_owned());
                (200, json!({ "dismissed": true }))
            }
            _ => (404, json!({ "message": "There’s no reminder for that computer." })),
        }
    }
}
