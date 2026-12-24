//! The Marketplace's integrations signed in on each computer, as a box with
//! `marketplace.remote-sign-in` and `marketplace.sign-in-all` says it (#5457): every computer's
//! sign-in with the box's own words and actions, Sign In on All walking the computers picked in
//! turn, what's missing on each integration's row (#5571: a dot per computer, the button's words,
//! the sheet's ticks), a scoped remove and a rename. Nothing real is reached: a sign-in finishes
//! when a test says so.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::Market;

/// Which computers the made-up setup has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// The same two computers as the stand-in's merged sessions.
    Setup,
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
    /// This Mac, mini-local, lokum-tailscale and hetzner, all there.
    Four,
    /// Eight computers, all there.
    Eight,
}

/// How a walk's pages end by themselves, for a shot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
    FirstDone,
    AllDone,
    Refuse(String),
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
    /// Not picked: passed by.
    left_out: HashSet<String>,
    /// The computers to walk as it started (its "1 of 3").
    walk: Vec<String>,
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
    /// Turned off: (app, computer). Its sign-in there is as it was.
    off: HashSet<(String, String)>,
    /// Computers on a Kuvo from before one could be turned off from another.
    no_switch: HashSet<String>,
    /// Each page handed out: attempt → (app, computer).
    attempts: HashMap<String, (String, String)>,
    flow: Option<Flow>,
    /// Computers that refuse a token sent to them, and why (computer → words).
    token_fails: HashMap<String, String>,
    /// Each token a computer was sent from the sheet, in order (only the stand-in's tests read it).
    tokens_sent: Vec<(String, String)>,
    /// The service's answer to a token's check, where it doesn't take it (status, words).
    token_check: Option<(u16, String)>,
    /// For a shot, how a walk's pages end as they're handed out: none (a test says), the first one
    /// signed in, all of them, or this computer's refused and the rest signed in.
    script: Option<Script>,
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
        if layout == Layout::Four {
            pcs.extend([pc("mini-key", "mini-local", false), pc("lokum-key", "lokum-tailscale", false), pc("hetzner-key", "hetzner", false)]);
            self.other = Some(("mini-key".into(), "mini-local".into()));
            self.fleet = Some(Fleet { pcs, next: 1, ..Fleet::default() });
            return;
        }
        if layout == Layout::Eight {
            pcs.extend(["mini-local", "lokum-tailscale", "hetzner", "studio", "build-1", "build-2", "air"].map(|name| pc(&format!("{name}-key"), name, false)));
            self.other = Some(("mini-local-key".into(), "mini-local".into()));
            self.fleet = Some(Fleet { pcs, next: 1, ..Fleet::default() });
            return;
        }
        if layout == Layout::Setup {
            pcs = vec![pc("key_stand_in", "Stand-in Mac", true), pc("key_devbox", "devbox", false)];
        } else if layout != Layout::One {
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
        self.fleet.is_some()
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
        if self.apps.iter().find(|(each, _)| each["id"] == json!(app)).is_some_and(|(each, _)| each["auth"] == json!("vault")) {
            return "signed-in";
        }
        if pc.here && self.connected(app) { "signed-in" } else { "not-signed-in" }
    }

    pub(super) fn is_off(&self, app: &str, computer: &str) -> bool {
        self.fleet.as_ref().is_some_and(|fleet| fleet.off.contains(&(app.to_owned(), computer.to_owned())))
    }

    /// Whether it's off on this computer.
    pub(super) fn off_here(&self, app: &str) -> bool {
        self.fleet.as_ref().is_some_and(|fleet| fleet.pcs.iter().any(|pc| pc.here && self.is_off(app, &pc.key)))
    }

    /// A test, an agent or another computer turns it off or on there.
    pub fn turn(&mut self, app: &str, computer: &str, on: bool) {
        if let Some(fleet) = self.fleet.as_mut() {
            let at = (app.to_owned(), computer.to_owned());
            if on { fleet.off.remove(&at); } else { fleet.off.insert(at); }
        }
    }

    /// The same of a server in `computer`'s own settings.
    pub fn turn_command(&mut self, computer: &str, server: &str, on: bool) {
        let (connection, words, tone) = if on { ("running", "Running", "good") } else { ("off", "Off", "quiet") };
        for local in self.locals.iter_mut().filter(|local| local["computer"] == computer && local["server"] == server) {
            local["connection"] = json!(connection);
            local["words"] = json!(words);
            local["tone"] = json!(tone);
        }
    }

    /// A test says `computer` is on a Kuvo from before Turn Off.
    pub fn cant_switch(&mut self, computer: &str) {
        if let Some(fleet) = self.fleet.as_mut() {
            fleet.no_switch.insert(computer.to_owned());
        }
    }

    /// One computer's row: off, or as it's signed in there, with Turn Off or Turn On where there
    /// are several.
    fn computer_row(&self, app: &Value, pc: &Pc) -> Value {
        let id = app["id"].as_str().unwrap_or_default();
        let fleet = self.fleet.as_ref().expect("a fleet");
        let off = !pc.away && self.is_off(id, &pc.key);
        let mut row = if off {
            let mut row = json!({ "computer": pc.key, "name": pc.name, "here": pc.here, "state": "off", "words": "Off", "actions": [] });
            match self.sign_in_state(id, pc) {
                "signed-in" => row["at"] = json!(1_796_000_000_000_i64),
                "not-signed-in" | "refused" if !matches!(app["auth"].as_str(), Some("vault" | "open")) => row["line"] = json!("You sign in again once it’s on."),
                _ => {}
            }
            row
        } else if app["auth"] == json!("open") {
            let (state, words, line) = match self.sign_in_state(id, pc) {
                "away" => ("away", "Away", None),
                "cant-keep" => ("cant-keep", "Can’t tell yet", Some("It can say once Kuvo updates there by itself.")),
                _ => ("signed-in", "On", None),
            };
            let mut row = json!({ "computer": pc.key, "name": pc.name, "here": pc.here, "state": state, "words": words, "actions": [] });
            if let Some(line) = line {
                row["line"] = json!(line);
            }
            row
        } else {
            self.sign_in_row(app, pc)
        };
        if fleet.pcs.len() > 1 && (off || row["state"] == json!("signed-in")) && row["removedHere"] != json!(true) {
            let mut turn = if off { json!({ "id": "turn-on", "title": "Turn On" }) } else { json!({ "id": "turn-off", "title": "Turn Off" }) };
            if fleet.no_switch.contains(&pc.key) {
                turn["enabled"] = json!(false);
                turn["why"] = json!(format!("Once Kuvo updates on {}", pc.name));
            }
            if let Some(actions) = row["actions"].as_array_mut() {
                actions.insert(0, turn);
            }
        }
        row
    }

    /// Turn Off or Turn On in the page's own menu: this computer's, named where there are others.
    fn menu_switch(&self, card: &Value) -> Option<Value> {
        let fleet = self.fleet.as_ref()?;
        let mut turn = match card["connection"].as_str() {
            Some("off") => json!({ "id": "turn-on", "title": "Turn On" }),
            Some("ready") => json!({ "id": "turn-off", "title": "Turn Off" }),
            _ => return None,
        };
        if fleet.pcs.len() > 1 {
            turn["on"] = json!(fleet.pcs.iter().find(|pc| pc.here)?.name);
        }
        Some(turn)
    }

    fn sign_in_row(&self, app: &Value, pc: &Pc) -> Value {
        let id = app["id"].as_str().unwrap_or_default();
        let token = app["auth"] == json!("token");
        let state = self.sign_in_state(id, pc);
        if app["auth"] == json!("vault") {
            let (row_state, words, line) = match state {
                "signed-in" => ("signed-in", "Connected", None),
                "waiting-for-integration" => ("waiting-for-integration", "Waiting for integration", Some(if pc.here { "The integration hasn’t reached this computer yet." } else { "The integration hasn’t reached it yet." })),
                "away" => ("away", "Away", None),
                "refused" => ("refused", "Key refused", Some("The service refused this key.")),
                _ => ("waiting-for-key", "Waiting for the key", Some(if pc.here { "The current key isn’t in this computer’s Vault yet." } else { "The current key isn’t in its Vault yet." })),
            };
            let mut row = json!({ "computer": pc.key, "name": pc.name, "here": pc.here, "state": row_state, "words": words, "actions": [] });
            if let Some(line) = line {
                row["line"] = json!(line);
            }
            if self.fleet.as_ref().is_some_and(|fleet| fleet.removed_here.contains(id)) && pc.here {
                row["removedHere"] = json!(true);
            }
            return row;
        }
        let (words, line, mut actions): (&str, Option<&str>, Vec<Value>) = match state {
            "signed-in" => ("Signed in", None, vec![json!({ "id": "sign-out", "title": "Sign Out" }), json!({ "id": "sign-in-again", "title": "Sign In Again" })]),
            "not-signed-in" => ("Not signed in", None, vec![json!({ "id": "sign-in", "title": "Sign In" })]),
            "signing-in" => ("Waiting for you in the browser", None, vec![]),
            "refused" => ("Sign-in refused", Some("The service refused the sign-in."), vec![json!({ "id": "try-again", "title": "Try Again" })]),
            "away" => ("Away", None, vec![]),
            _ if pc.here => ("Can’t keep sign-ins yet", Some("It can keep sign-ins once Kuvo updates by itself."), vec![]),
            _ => ("Can’t keep sign-ins yet", Some("It can keep sign-ins once Kuvo updates."), vec![]),
        };
        if token {
            for action in &mut actions {
                if action["id"] == json!("sign-out") {
                    continue;
                }
                // (Entered here for any computer: another one's is sealed to it.)
                action["form"] = json!({ "title": "Sign In", "submit": "Sign In", "fields": [{ "id": "token", "title": "Personal access token", "kind": "password" }] });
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

    /// What the card of an installed app that asks for a sign-in adds (nothing for one that doesn't),
    /// in the box's words: the row's summary, a dot per computer, its button, the sheet's ticks.
    pub(super) fn checklist_card(&self, app: &Value, card: &mut Value) {
        let Some(fleet) = self.fleet.as_ref().filter(|_| self.fleet_on()) else { return };
        let mut rows: Vec<Value> = fleet.pcs.iter().map(|pc| self.computer_row(app, pc)).collect();
        let off: Vec<&str> = rows.iter().filter(|row| row["state"] == json!("off")).map(|row| row["name"].as_str().unwrap_or_default()).collect();
        let could = rows.iter().filter(|row| row["removedHere"] != json!(true)).count();
        let off_words = match off.as_slice() {
            [] => None,
            off if off.len() == could => Some("Off".to_owned()),
            [one] => Some(format!("Off on {one}")),
            off => Some(format!("Off on {} of {could} computers", off.len())),
        };
        let everywhere = !off.is_empty() && off.len() == could;
        if let Some(words) = &off_words {
            card["off"] = json!({ "words": words, "everywhere": everywhere });
        }
        if app["auth"] == json!("open") {
            card["checklistActions"] = json!(self.menu_switch(card).into_iter().collect::<Vec<_>>());
            if rows.len() > 1 {
                card["signIns"] = json!(rows);
            }
            return;
        }
        let token = app["auth"] == json!("token");
        let key = app["auth"] == json!("vault");
        // (One it's off on isn't missing anything, nor counted: as one it was removed from.)
        let unused = |row: &Value| row["removedHere"] == json!(true) || row["state"] == json!("off");
        let count = rows.iter().filter(|row| row["state"] == json!("signed-in")).count();
        let of = rows.iter().filter(|row| !unused(row)).count();
        let missing_row = |row: &Value| !key && matches!(row["state"].as_str(), Some("not-signed-in" | "refused")) && row["removedHere"] != json!(true);
        let can = |row: &Value| missing_row(row) && row["actions"].as_array().is_some_and(|actions| actions.iter().any(|action| matches!(action["id"].as_str(), Some("sign-in" | "try-again")) && action["enabled"] != json!(false)));
        let offered = rows.iter().filter(|row| missing_row(row)).count();
        let refused = !key && rows.iter().any(|row| row["state"] == json!("refused"));
        let words = match (key, of, count) {
            (true, 1, 1) => "Connected".to_owned(),
            (true, 1, _) => "Not connected".to_owned(),
            (true, _, count) if count == of => "Connected".to_owned(),
            (true, _, _) => format!("Connected on {count} of {of} computers"),
            (false, 1, 1) => "Signed in".to_owned(),
            (false, 1, _) => "Not signed in".to_owned(),
            (false, _, count) if count == of => "Signed in".to_owned(),
            _ => format!("Signed in on {count} of {of} computers"),
        };
        let words = if everywhere { "Off".to_owned() } else { words };
        card["signedIn"] = json!({ "count": count, "of": of, "words": match &off_words { Some(off) if !everywhere => format!("{words}. {off}"), _ => words.clone() } });
        card["status"] = json!({ "words": words, "tone": if everywhere { "quiet" } else if count == of { "good" } else if refused { "warning" } else { "quiet" } });
        let mut actions = vec![json!({ "id": "remove", "title": "Remove…", "style": "destructive", "scopes": [{ "id": "here", "title": "This computer only" }, { "id": "all", "title": "All computers" }], "defaultScope": "here" })];
        if app["origin"] == json!("custom") {
            actions.push(json!({ "id": "rename", "title": "Rename" }));
        }
        actions.extend(self.menu_switch(card));
        if offered > 0 {
            actions.push(json!({ "id": "sign-in-all", "title": if offered == 1 { "Sign In on 1 Computer".to_owned() } else { format!("Sign In on All {offered}") }, "count": offered }));
        }
        let dot = |row: &Value| -> (&'static str, String) {
            let name = row["name"].as_str().unwrap_or_default();
            let removed = row["removedHere"] == json!(true);
            if key {
                let (state, words) = match row["state"].as_str().unwrap_or_default() {
                    _ if removed => ("away", "Removed there".to_owned()),
                    "signed-in" => ("signed-in", "Connected".to_owned()),
                    "away" => ("away", "Away".to_owned()),
                    _ => ("problem", row["words"].as_str().unwrap_or_default().to_owned()),
                };
                return (state, format!("{name} · {words}"));
            }
            let (state, words) = match row["state"].as_str().unwrap_or_default() {
                _ if removed => ("away", "Removed there".to_owned()),
                "signed-in" => ("signed-in", "Signed in".to_owned()),
                "not-signed-in" => ("not-yet", "Not signed in yet".to_owned()),
                "signing-in" => ("not-yet", "Signing in".to_owned()),
                "refused" => ("refused", "Refused".to_owned()),
                "away" => ("away", "Away".to_owned()),
                _ => ("problem", row["words"].as_str().unwrap_or_default().to_owned()),
            };
            (state, format!("{name} · {words}"))
        };
        if of > 1 && count < of {
            if of <= 5 {
                card["signedIn"]["dots"] = json!(rows.iter().filter(|row| !unused(row)).map(|row| {
                    let (state, label) = dot(row);
                    json!({ "computer": row["computer"], "name": row["name"], "state": state, "label": label })
                }).collect::<Vec<_>>());
            } else {
                card["signedIn"]["short"] = json!(format!("{count} of {of} computers"));
            }
        }
        if offered > 0 {
            card["signedIn"]["missing"] = json!(offered);
        }
        let offer: Vec<&Value> = rows.iter().filter(|row| can(row)).collect();
        let names: Vec<&str> = offer.iter().map(|row| row["name"].as_str().unwrap_or_default()).collect();
        let refused_offer = offer.iter().any(|row| row["state"] == json!("refused"));
        if !offer.is_empty() {
            let verb = if refused_offer { "Reconnect" } else { "Sign In" };
            let title = match names.as_slice() {
                _ if of == 1 => verb.to_owned(),
                [one] => format!("{verb} on {one}"),
                several if refused_offer => format!("Reconnect {}", several.len()),
                several if count == 0 => format!("Sign In on {} Computers", several.len()),
                several => format!("Sign In on {} More", several.len()),
            };
            card["signedIn"]["action"] = json!({ "id": "sign-in-all", "title": title, "count": offer.len() });
        }
        if of > 1 && offered > 0 {
            let mut pick = json!({});
            if token && !offer.is_empty() {
                pick["line"] = json!("Paste the token once. It’s saved on each computer you pick, in that computer’s own vault.");
                pick["field"] = json!({ "id": "token", "title": "Personal access token", "kind": "password" });
                pick["go"] = json!("Save on {count} Computers");
                pick["goOne"] = json!("Save on {name}");
                pick["saving"] = json!("Saving…");
                pick["checking"] = json!("Checking the token…");
                pick["savingMany"] = json!("Saving on {count} Computers…");
                pick["savingOne"] = json!("Saving on {name}…");
            } else if !offer.is_empty() {
                pick["line"] = json!("Your browser opens here for each computer you pick, one at a time.");
                pick["go"] = json!(if refused_offer { "Reconnect {count} Computers" } else { "Sign In on {count} Computers" });
                pick["goOne"] = json!(if refused_offer { "Reconnect on {name}" } else { "Sign In on {name}" });
            }
            let away: Vec<&str> = rows.iter().filter(|row| row["state"] == json!("away") && row["removedHere"] != json!(true)).map(|row| row["name"].as_str().unwrap_or_default()).collect();
            if !away.is_empty() {
                pick["later"] = json!(format!("{} more when {} {} back", away.len(), list(&away), if away.len() == 1 { "is" } else { "are" }));
            }
            card["pick"] = pick;
            for row in rows.iter_mut() {
                let can = can(row);
                row["pick"] = json!({ "ticked": row["state"] == json!("signed-in") || can, "enabled": can });
            }
        }
        card["checklistActions"] = json!(actions);
        card["signIns"] = json!(rows);
        if app["origin"] == json!("custom") {
            if let Some(host) = app["url"].as_str().and_then(|url| url.strip_prefix("https://")).and_then(|rest| rest.split(['/', '?', '#']).next()) {
                card["host"] = json!(host);
            }
        }
    }

    /// Integrations across the computers (#5571): mcp.cloudflare.com signed in on This Mac alone;
    /// with `many`, 20 more, most signed in everywhere and a few on some.
    pub fn many_integrations(&mut self, many: bool) {
        self.apps.clear();
        let link = |host: &str| json!({ "id": host.replace('.', "-"), "title": host, "category": "", "summary": "Custom MCP server.", "origin": "custom", "auth": "oauth", "url": format!("https://{host}/mcp") });
        self.apps.push((link("mcp.cloudflare.com"), true));
        if !many {
            return;
        }
        for id in ["linear", "notion", "sentry", "atlassian", "github", "neon", "stripe", "supabase", "cloudflare-docs", "huggingface"] {
            if let Some(app) = self.catalog_app(id) {
                self.apps.push((app, true));
            }
        }
        for host in ["mcp.vercel.com", "mcp.figma.com", "mcp.asana.com", "mcp.intercom.com", "mcp.zapier.com", "mcp.hubspot.com", "mcp.airtable.com", "mcp.canva.com", "mcp.monday.com", "mcp.webflow.com"] {
            self.apps.push((link(host), true));
        }
        let others: Vec<String> = self.fleet.as_ref().map(|fleet| fleet.pcs.iter().filter(|pc| !pc.here).map(|pc| pc.key.clone()).collect()).unwrap_or_default();
        // (Where each is signed in beyond This Mac: most everywhere, a few on some.)
        let some: &[(&str, &[&str])] = &[
            ("mcp-cloudflare-com", &[]),
            ("github", &[]),
            ("linear", &["mini-key", "lokum-key"]),
            ("notion", &["mini-key"]),
            ("mcp-figma-com", &[]),
            ("mcp-zapier-com", &["hetzner-key"]),
            ("supabase", &["mini-key", "lokum-key"]),
        ];
        let ids: Vec<String> = self.apps.iter().filter(|(app, _)| app["auth"] != json!("open")).filter_map(|(app, _)| app["id"].as_str().map(str::to_owned)).collect();
        for id in ids {
            let on: Vec<String> = match some.iter().find(|(each, _)| *each == id) {
                Some((_, on)) => on.iter().map(|key| (*key).to_owned()).collect(),
                None => others.clone(),
            };
            for computer in on {
                self.sign_in_done(&id, &computer);
            }
        }
        // (One refused by the service, to show how that reads.)
        self.sign_in_refused("notion", "hetzner-key");
    }

    /// A token sent to `computer` isn't kept there, for this reason (none: it's kept again).
    pub fn token_fails(&mut self, computer: &str, words: Option<&str>) {
        if let Some(fleet) = self.fleet.as_mut() {
            match words {
                Some(words) => fleet.token_fails.insert(computer.to_owned(), words.to_owned()),
                None => fleet.token_fails.remove(computer),
            };
        }
    }

    /// The service refuses a token's check (422), or can't be reached (502), with these words;
    /// `None`: it takes it.
    pub fn token_check(&mut self, answer: Option<(u16, &str)>) {
        if let Some(fleet) = self.fleet.as_mut() {
            fleet.token_check = answer.map(|(status, words)| (status, words.to_owned()));
        }
    }

    /// Each `(computer, token)` sent from the sheet so far.
    pub fn tokens_sent(&self) -> Vec<(String, String)> {
        self.fleet.as_ref().map(|fleet| fleet.tokens_sent.clone()).unwrap_or_default()
    }

    /// For a shot: a walk's pages end by themselves, as `script` says.
    pub fn walk_script(&mut self, script: Script) {
        if let Some(fleet) = self.fleet.as_mut() {
            fleet.script = Some(script);
        }
    }

    /// Whether the card's row offers something to sign in (the Not Signed In filter).
    pub(super) fn missing(card: &Value) -> bool {
        card["signedIn"]["missing"].as_u64().is_some_and(|missing| missing > 0)
    }

    /// A test says the computer is away, or back.
    pub fn computer_away(&mut self, key: &str, away: bool) {
        if let Some(pc) = self.fleet.as_mut().and_then(|fleet| fleet.pcs.iter_mut().find(|pc| pc.key == key)) {
            pc.away = away;
        }
    }

    /// A test says `computer` is still waiting for `app` to reach it, or has it now.
    pub fn waiting_for_integration(&mut self, app: &str, computer: &str, waiting: bool) {
        if let Some(fleet) = self.fleet.as_mut() {
            let at = (app.to_owned(), computer.to_owned());
            if waiting {
                fleet.states.insert(at, "waiting-for-integration");
            } else {
                fleet.states.remove(&at);
            }
        }
    }

    /// A test says `computer` is still waiting for `app`'s key to reach its Vault, or has it now.
    pub fn waiting_for_key(&mut self, app: &str, computer: &str, waiting: bool) {
        if let Some(fleet) = self.fleet.as_mut() {
            let at = (app.to_owned(), computer.to_owned());
            if waiting {
                fleet.states.insert(at, "waiting-for-key");
            } else {
                fleet.states.remove(&at);
            }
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
                if flow.left_out.contains(&pc.key) {
                    row["leftOut"] = json!(true);
                }
                row
            })
            .collect();
        let mut answer = json!({ "attempt": flow.attempt, "state": flow.state, "computers": computers });
        let name = |key: &str| fleet.pcs.iter().find(|pc| pc.key == key).map_or(key.to_owned(), |pc| pc.name.clone());
        if let (Some((_, computer)), "running") = (flow.current.as_ref(), flow.state) {
            let at = flow.walk.iter().position(|key| key == computer);
            answer["step"] = json!(format!("Signing in for {} · {} of {}", name(computer), at.map_or(1, |at| at + 1), flow.walk.len().max(1)));
            let after = at.map_or(&flow.walk[..0], |at| &flow.walk[at + 1..]);
            let walkable = |key: &String| !flow.skipped.contains(key) && fleet.pcs.iter().find(|pc| &pc.key == key).is_some_and(|pc| matches!(self.sign_in_state(app, pc), "not-signed-in" | "refused"));
            if let Some(next) = after.iter().find(|key| walkable(key)) {
                answer["next"] = json!(format!("Next: {}", name(next)));
            }
        }
        if flow.state == "finished" {
            let mut reasons: Vec<(&str, Vec<String>)> = Vec::new();
            let mut left = 0;
            for pc in fleet.pcs.iter().filter(|pc| !flow.left_out.contains(&pc.key)) {
                let state = self.sign_in_state(app, pc);
                if state == "signed-in" {
                    continue;
                }
                left += 1;
                let why = match state {
                    "refused" => "refused",
                    _ if flow.skipped.contains(&pc.key) => "skipped",
                    "away" => "away",
                    "cant-keep" => "can’t sign in yet",
                    _ => "not signed in",
                };
                match reasons.iter_mut().find(|(each, _)| *each == why) {
                    Some((_, names)) => names.push(pc.name.clone()),
                    None => reasons.push((why, vec![pc.name.clone()])),
                }
            }
            answer["doneTone"] = json!(if left == 0 { "good" } else { "warning" });
            answer["done"] = json!(if left == 0 {
                "All signed in".to_owned()
            } else {
                let parts: Vec<String> = reasons.iter().map(|(why, names)| format!("{why} on {}", list(&names.iter().map(String::as_str).collect::<Vec<_>>()))).collect();
                format!("{left} left: {}", parts.join(", "))
            });
        }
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
            let first = self.fleet.as_ref().and_then(|fleet| fleet.flow.as_ref()).is_some_and(|flow| flow.walk.first() == Some(&computer));
            match self.fleet.as_ref().and_then(|fleet| fleet.script.clone()) {
                Some(Script::Refuse(key)) if key == computer => {
                    self.mark(&id, &computer, "refused");
                    self.fleet.as_mut().and_then(|fleet| fleet.flow.as_mut()).expect("a flow").skipped.insert(computer);
                    continue;
                }
                Some(Script::AllDone | Script::Refuse(_)) => {
                    self.mark(&id, &computer, "signed-in");
                    continue;
                }
                Some(Script::FirstDone) if first => {
                    self.mark(&id, &computer, "signed-in");
                    continue;
                }
                _ => {}
            }
            let flow = self.fleet.as_mut().expect("a fleet").flow.as_mut().expect("a flow");
            flow.current = Some((attempt, computer));
            return;
        }
    }

    /// Turn Off and Turn On: the change, and the page and row as they are then.
    pub(crate) fn turned(&mut self, id: &str, on: bool, body: &Value, name: &str) -> (u16, Value) {
        let (status, shown) = self.turn_and_show(id, on, body, name);
        if status == 200 {
            self.turns += 1;
            let mut line = shown.clone();
            (line["n"], line["id"]) = (json!(self.turns), json!(id));
            crate::stand_in::contract::line("kuvo/marketplace/turned/events", &line, crate::stand_in::contract::stops());
            self.turn_followers.retain(|_, sender| sender.send(line.to_string()).is_ok());
        }
        (status, shown)
    }

    fn turn_and_show(&mut self, id: &str, on: bool, body: &Value, name: &str) -> (u16, Value) {
        if let Some((computer, server)) = id.strip_prefix("local:").and_then(|id| id.split_once(':')) {
            self.turn_command(computer, server, on);
            let Some(local) = self.locals.iter().find(|local| local["computer"] == computer && local["server"] == server) else {
                return (404, json!({ "message": "There’s no Marketplace item here." }));
            };
            let mut card = self.local_card(local, name);
            self.told(&mut card);
            return (200, json!({ "row": self.row(&card), "app": card }));
        }
        let Some(fleet) = self.fleet.as_ref() else { return (404, json!({ "message": "There’s no Marketplace item here." })) };
        let Some(pc) = fleet.pcs.iter().find(|pc| body["computer"].as_str().map_or(pc.here, |key| pc.key == key)) else {
            return (404, json!({ "message": "That computer is no longer in your setup." }));
        };
        let key = pc.key.clone();
        if pc.away {
            return (503, json!({ "message": format!("{} is away. Try again when it’s back.", pc.name) }));
        }
        if self.turn_fails {
            return (503, json!({ "message": format!("{} didn’t answer. Try again.", pc.name) }));
        }
        self.turn(id, &key, on);
        let Some((app, connected)) = self.apps.iter().find(|(app, _)| app["id"] == json!(id)) else {
            return (404, json!({ "message": "Add the app first." }));
        };
        let mut card = self.app_card(app, true, *connected, true);
        self.told(&mut card);
        (200, json!({ "row": self.row(&card), "app": card }))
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
                    // (Another computer's token is sealed to it from here, as the box does.)
                    if body["token"].as_str().is_none_or(|token| token.len() < 4) {
                        return (400, json!({ "message": "Enter the personal access token issued by the service." }));
                    }
                    self.mark(id, &computer, "signed-in");
                    return (200, json!({ "connection": "ready", "problems": [] }));
                }
                (200, self.page(&app, &computer))
            }
            "save-token" => {
                // (A token pasted once, saved on each computer picked; each says how it went.)
                let token = body["token"].as_str().unwrap_or_default();
                if app["auth"] != json!("token") || token.len() < 4 {
                    return (400, json!({ "message": "Enter the personal access token issued by the service." }));
                }
                // (Checked with the service first: refused or not reachable, it goes nowhere.)
                if let Some((status, words)) = self.fleet.as_ref().and_then(|fleet| fleet.token_check.clone()) {
                    return (status, json!({ "message": words }));
                }
                if body["check"] == json!(true) {
                    return (200, json!({ "checked": true }));
                }
                let picked: Vec<String> = body["computers"].as_array().into_iter().flatten().filter_map(|key| key.as_str().map(str::to_owned)).collect();
                let mut computers = Vec::new();
                for key in picked {
                    let Some((name, away)) = self.fleet.as_ref().and_then(|fleet| fleet.pcs.iter().find(|pc| pc.key == key)).map(|pc| (pc.name.clone(), pc.away)) else { continue };
                    let fails = self.fleet.as_ref().and_then(|fleet| fleet.token_fails.get(&key).cloned());
                    if !away && let Some(fleet) = self.fleet.as_mut() {
                        fleet.tokens_sent.push((key.clone(), token.to_owned()));
                    }
                    let why = if away { Some(format!("{name} is away. It can be saved there when it’s back.")) } else { fails };
                    computers.push(match why {
                        Some(why) => json!({ "computer": key, "name": name, "state": "failed", "words": "Not saved", "line": why, "actions": [{ "id": "try-again", "title": "Try Again" }], "pasteAgain": "Paste the token again to retry" }),
                        None => {
                            self.mark(id, &key, "signed-in");
                            json!({ "computer": key, "name": name, "state": "signed-in", "words": "Signed in" })
                        }
                    });
                }
                (200, json!({ "computers": computers }))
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
                        // (Only the computers picked, where the app says which.)
                        let picked: Option<HashSet<String>> = body["computers"].as_array().map(|list| list.iter().filter_map(|key| key.as_str().map(str::to_owned)).collect());
                        let pcs = &self.fleet.as_ref().expect("a fleet").pcs;
                        let left_out: HashSet<String> = pcs.iter().filter(|pc| picked.as_ref().is_some_and(|picked| !picked.contains(&pc.key))).map(|pc| pc.key.clone()).collect();
                        let order: Vec<String> = pcs.iter().filter(|pc| !left_out.contains(&pc.key) && matches!(self.sign_in_state(id, pc), "not-signed-in" | "refused")).map(|pc| pc.key.clone()).collect();
                        let fleet = self.fleet.as_mut().expect("a fleet");
                        let attempt = format!("all-{}", fleet.next);
                        fleet.next += 1;
                        fleet.flow = Some(Flow { attempt, app: id.to_owned(), walk: order.clone(), order, at: 0, skipped: HashSet::new(), left_out, current: None, state: "running" });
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
}

/// The sheet as the box opens it for one computer's sign-in (`?computer=`, its row in the Vault,
/// #5638): that row has `focus`, and nothing is picked or walked.
pub(super) fn focus_card(card: &mut Value, computer: &str) {
    let Some(rows) = card["signIns"].as_array_mut() else { return };
    let Some(row) = rows.iter_mut().find(|row| row["computer"] == json!(computer)) else { return };
    row["focus"] = json!(true);
    for row in rows.iter_mut() {
        if let Some(row) = row.as_object_mut() {
            row.remove("pick");
        }
    }
    if let Some(card) = card.as_object_mut() {
        card.remove("pick");
    }
    if let Some(actions) = card["checklistActions"].as_array_mut() {
        actions.retain(|action| action["id"] != json!("sign-in-all"));
    }
}
