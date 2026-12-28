//! What an agent does with the person's services and MCP servers when they ask: says which there
//! are, adds one, signs in to it, turns it off and on, and removes it. It goes through the same
//! code as the Marketplace page's own buttons.
//!
//! What gives agents more, or can't be put back, asks on a card. One that needs a sign-in or a key
//! is only opened from its card, in Marketplace: neither ever passes through a conversation, and
//! the card ends by itself once the service answers here. Turning off happens at once, with Undo.
use super::*;
use super::own_skills::listed;
use super::skill_proposals::{message, refusal};
use super::skill_tools::Came;
use crate::proposals::{Answer, AtOnce, Change, Done, Draft, Later, ProposalKind, Style, View};
use crate::skills::{pasted::{self, Pasted}, web};
use kuvo_agents::{redact_credentials, tool_relay::refers};
use kuvo_server::Refusal;
use serde::{Deserialize, Serialize};
use url::Url;

pub const KIND: &str = "service";
const TEXT: usize = 8_000;
const UNKNOWN: &str = "A service Kuvo doesn’t know";
const NOT_LISTED: &str = "Kuvo’s list doesn’t have it any more.";
const LISTED_CHANGED: &str = "It changed in Kuvo’s list since. Ask for it again.";
const NEXT: &str = "Every agent can use it from its next message.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Act {
    /// The person signs in, or gives its key, in Marketplace. `id`: one of Kuvo's list, or one the
    /// person has; without it, it's added by its address there.
    Connect {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Kuvo's list's entry as it was when the card was made, for one the person doesn't have.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
        title: String,
        url: String,
        key: bool,
    },
    /// One that needs no sign-in. `id`: from Kuvo's list.
    Add {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// As above.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
        title: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// A server that runs as a command on one computer.
    Command { input: String, title: String, computer: String, computer_name: String },
    TurnOn { id: String, title: String },
    /// `here`: only turned off, on this computer.
    Remove { id: String, title: String, here: bool },
    /// Done already: Undo turns it on again.
    TurnOff { id: String, title: String },
}

/// One of the person's, wherever it's kept.
struct Service {
    id: String,
    title: String,
    /// A shared one's installation. None: a server in one computer's own settings.
    app: Option<InstalledApp>,
    /// Whose settings a server is in.
    computer: String,
    computer_name: String,
    command: bool,
    /// `on`, `sign-in`, `off`, `locked`, or `unavailable`.
    state: &'static str,
    said: String,
}

fn switched(payload: &Value) -> Result<(String, String, bool), String> {
    match act_of(payload)? {
        Act::TurnOn { id, title } => Ok((id, title, true)),
        Act::TurnOff { id, title } => Ok((id, title, false)),
        _ => Err("This can’t be undone any more.".into()),
    }
}

fn act_of(payload: &Value) -> Result<Act, String> {
    serde_json::from_value(payload.clone()).map_err(|_| "Kuvo couldn't read this proposal.".to_owned())
}

fn conflict(why: impl Into<String>) -> Refusal { Refusal::new(StatusCode::CONFLICT, why.into()) }

fn host(url: &str) -> String {
    Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| url.to_owned())
}

fn done(answer: (u16, Value)) -> Result<Value, (u16, Value)> { if answer.0 == 200 { Ok(answer.1) } else { Err(answer) } }

fn line(key: &str, title: &str, now: impl Into<String>) -> Change {
    Change { key: key.into(), title: title.into(), style: Style::Line, now: Some(now.into()), ..Change::default() }
}

impl MarketplaceService {
    async fn services(&self) -> Result<Vec<Service>, String> {
        let state = self.read_state().map_err(message)?;
        let here = self.peers.computers(&self.computer_name).into_iter().find(|computer| computer.here);
        let (key, name) = here.map_or_else(|| (String::new(), self.computer_name.clone()), |computer| (computer.key, computer.name));
        let mut found = Vec::new();
        for app in state.apps {
            let removed = self.installations.removed_here(&app);
            let (state, said) = match self.connections.connection_state(&app).await {
                _ if removed => ("off", format!("removed from {name}")),
                "off" => ("off", format!("off on {name}")),
                "ready" => ("on", format!("works on {name}")),
                "locked" => ("locked", format!("waits on {name}: its Vault is locked")),
                "sign-in" => ("sign-in", format!("needs the user to sign in on {name}")),
                _ => ("unavailable", format!("doesn't answer on {name} just now")),
            };
            found.push(Service { id: app.id.clone(), title: app.title.clone(), app: Some(app), computer: key.clone(), computer_name: name.clone(), command: false, state, said });
        }
        for row in self.integration_cards().await {
            let (state, words) = match str_at(&row, "connection") {
                "off" => ("off", "off"),
                "sign-in" => ("sign-in", "needs the user to sign in"),
                "failed" => ("unavailable", "couldn't be started or reached"),
                "connecting" => ("on", "is connecting"),
                _ => ("on", "on"),
            };
            let on = str_at(&row, "computerName").to_owned();
            found.push(Service {
                id: str_at(&row, "id").into(), title: str_at(&row, "title").into(), app: None, computer: str_at(&row, "computer").into(),
                command: row["transport"] == "local", state, said: format!("only on {on}, {words}"), computer_name: on,
            });
        }
        Ok(found)
    }

    /// The one an agent named, by its id or its name; on `computer`, where several have it.
    async fn service(&self, named: &str, computer: Option<&str>) -> Result<Service, String> {
        self.refresh_installations().await.map_err(message)?;
        let services = self.services().await?;
        let called = |service: &&Service| service.id == named || service.title.eq_ignore_ascii_case(named) || service.app.is_some() && service.id.eq_ignore_ascii_case(named);
        let on = |service: &Service| computer.is_none_or(|computer| service.app.is_some() || service.computer == computer || service.computer_name.eq_ignore_ascii_case(computer));
        let mut fits: Vec<Service> = services.into_iter().filter(|service| called(&service) && on(service)).collect();
        match fits.len() {
            1 => Ok(fits.remove(0)),
            0 => {
                let away = self.away();
                let away = if away.is_empty() { String::new() } else { format!(" {} can't be reached now, so what only runs there isn't known.", listed(&away)) };
                Err(format!("The user has no service or MCP server called {named}. Call service_read to list them.{away}"))
            }
            _ => Err(format!("Several are called {named}: {}. Give one's id as service.", fits.iter().map(|service| format!("{} ({})", service.id, service.said)).collect::<Vec<_>>().join(", "))),
        }
    }

    fn away(&self) -> Vec<String> {
        self.peers.computers(&self.computer_name).into_iter().filter(|computer| !computer.here && !computer.available).map(|computer| computer.name).collect()
    }

    /// `service_read`.
    pub async fn read_services(&self) -> Result<String, String> {
        let behind = self.refresh_installations().await.is_err() || !self.list_state().confirmed();
        let services = self.services().await?;
        let mut told: Vec<String> = services.iter().map(|service| {
            let what = match &service.app { Some(app) => host(&app.url), None if service.command => "runs as a command".to_owned(), None => "at its own address".to_owned() };
            format!("- {}: {}, {what}, {}", service.id, service.title, service.said)
        }).collect();
        if told.is_empty() { told.push("The user has no services or MCP servers yet.".into()); }
        let away = self.away();
        if !away.is_empty() { told.push(format!("\n{} can't be reached now: servers that only run there aren't listed.", listed(&away))); }
        if behind { told.push("\n(The main computer couldn't be asked just now, so this may be behind.)".into()); }
        Ok(told.join("\n"))
    }

    /// `service_add`: always a card.
    pub async fn add_service(&self, args: &serde_json::Map<String, Value>, access: crate::tool_access::ToolAccess) -> Result<Came, String> {
        let word = |field: &str| args.get(field).and_then(Value::as_str).map(str::trim).filter(|given| !given.is_empty());
        let from = word("from").filter(|from| from.len() <= TEXT).ok_or("Give from: the service's https address, the command that runs it, or its name in Kuvo's list.")?;
        let (name, reason) = (word("name").map(str::to_owned), word("why").map(str::to_owned));
        for given in [Some(from), name.as_deref()].into_iter().flatten() {
            if refers(&json!(given)) { return Err("{env:…} and {file:…} fill in a variable or a file of this computer, which can be a key. Leave them out: the user adds those, in Marketplace.".into()); }
            if redact_credentials(given) != given { return Err("That has a key or a password in it, which never goes through a conversation. Leave it out: the user gives it themselves, in Marketplace.".into()); }
        }
        if !crate::integrations::mcp_setup::server_setups(from).is_empty() || from.starts_with(['{', '[']) {
            return Err("That's setup text for another app. Give only the server's address, or the command that runs it.".into());
        }
        self.refresh_installations().await.map_err(message)?;
        let state = self.read_state().map_err(message)?;
        // (By name, one of Kuvo's list.)
        if let Some(app) = self.catalog.offered_apps().into_iter().find(|app| app.id.eq_ignore_ascii_case(from) || app.title.eq_ignore_ascii_case(from)) {
            access.website(&app.url).await?;
            return self.known_card(&state, &app.id, reason);
        }
        if from.contains("://") && !from.contains(char::is_whitespace) {
            let url = Url::parse(from).map_err(|_| format!("{from} isn't an address."))?;
            if !web::allowed(&url) {
                return Err("Only public https addresses are added this way. A server on the user's own computer or network goes in with settings_change: page mcp, row servers, action add.".into());
            }
            if let Pasted::Repository(_) | Pasted::Owner(_) | Pasted::Zip(_) = pasted::pasted(from) {
                return Err("That's where its code is, not the service. Read its README for its address or the command that runs it, and give that. If it holds skills, use skill_add.".into());
            }
            access.website(url.as_str()).await?;
            return self.address_card(&state, &url, name, reason).await;
        }
        match pasted::pasted(from) {
            Pasted::Repository(_) | Pasted::Owner(_) => return Err("That's where its code is, not the service. Read its README for its address or the command that runs it, and give that. If it holds skills, use skill_add.".into()),
            Pasted::Words(words) if !words.contains(' ') => return Err(format!("Kuvo's list has no service called {words}. Find its address, or the command that runs it, and give that.")),
            _ => {}
        }
        access.check("shell", vec![from.into()]).await?;
        let wanted = word("computer");
        let computer = self.peers.computers(&self.computer_name).into_iter()
            .find(|computer| wanted.map_or(computer.here, |wanted| computer.key == wanted || computer.name.eq_ignore_ascii_case(wanted)))
            .ok_or_else(|| format!("The user has no computer called {}. Theirs are {}.", wanted.unwrap_or("this"), listed(&self.peers.computers(&self.computer_name).into_iter().map(|computer| computer.name).collect::<Vec<_>>())))?;
        // (Read by the computer it's for. One that's away reads it once the person says yes.)
        let title = if computer.available {
            let check = done(self.local_on(&computer.key, "check-local", json!({ "input": from, "title": name })).await).map_err(message)?;
            if check["nameTaken"] == true {
                return Err(format!("{} already has a server called {}. If it's another one, give this one a name of its own.", computer.name, str_at(&check, "server")));
            }
            str_at(&check, "server").to_owned()
        } else {
            name.ok_or_else(|| format!("{} can't be reached now. Give the server a name, and the card waits until it's back.", computer.name))?
        };
        Ok(Came::Ask(Draft {
            kind: KIND, key: format!("local:{}:{title}", computer.key), title: title.clone(), quiet: false, reason,
            declined: format!("The server {title} wasn't added."), declined_words: "Not added".into(),
            payload: json!(Act::Command { input: from.into(), title, computer: computer.key, computer_name: computer.name }),
        }))
    }

    fn known_card(&self, state: &Installations, id: &str, reason: Option<String>) -> Result<Came, String> {
        if let Some(had) = state.apps.iter().find(|app| app.id == id) {
            return Err(format!("The user has {} already. service_read says how it stands; service_change signs in to it, or turns it on.", had.title));
        }
        let (app, digest) = self.listed_app(id).ok_or("That service isn't in Kuvo's list any more.")?;
        Ok(Came::Ask(if app.auth == "open" {
            add_draft(Act::Add { id: Some(app.id.clone()), digest: Some(digest), title: app.title.clone(), url: app.url, name: None }, &app.id, app.title, reason)
        } else {
            connect_draft(Some(app.id), Some(digest), app.title, app.url, app.auth == "token", true, reason)
        }))
    }

    /// An address, asked what it is: with a sign-in, a key, or neither.
    async fn address_card(&self, state: &Installations, url: &Url, name: Option<String>, reason: Option<String>) -> Result<Came, String> {
        if let Some(had) = state.apps.iter().find(|app| duplicates::same_endpoint(&app.url, url.as_str())) {
            return self.known_card(state, &had.id, reason);
        }
        if let Some(known) = self.known_service(url).await {
            return self.known_card(state, str_at(&known["app"], "id"), reason);
        }
        if !is_endpoint(url.as_str()) { return Err("Give the address without a user name, a password or anything after a question mark: those can hold a key.".into()); }
        let asked = InstalledApp {
            id: "look".into(), title: "look".into(), category: String::new(), summary: String::new(), url: url.to_string(), auth: "open".into(), origin: "custom".into(),
            logo: None, headers: Default::default(), codemode: None, vault_header: None, installation: None,
        };
        let site = host(url.as_str());
        let nothing = || format!("No MCP server answers at {url}. Check the address in its documentation.");
        let (challenge, says, _) = self.connections.probe_app(&asked).await.map_err(|_| nothing())?;
        let Some(challenge) = challenge else {
            let title = name.clone().or(says).ok_or_else(nothing)?;
            return Ok(Came::Ask(add_draft(Act::Add { id: None, digest: None, title: title.clone(), url: url.to_string(), name }, url.as_str(), title, reason)));
        };
        let key = matches!(self.connections.discover_oauth(&asked, challenge).await, Err(error) if error.needs_key);
        Ok(Came::Ask(connect_draft(None, None, name.unwrap_or(site), url.to_string(), key, true, reason)))
    }

    /// Only a switch that keeps the sign-in can skip a card.
    pub async fn change_service(&self, args: &serde_json::Map<String, Value>, requested: bool) -> Result<Came, String> {
        let word = |field: &str| args.get(field).and_then(Value::as_str).map(str::trim).filter(|given| !given.is_empty());
        let service = self.service(word("service").ok_or("Give service: its id, as service_read lists it.")?, word("computer")).await?;
        let reason = word("why").map(str::to_owned);
        // Another computer may only know the original card flow.
        let requested = requested && (service.app.is_some() || self.peers.computers(&self.computer_name)
            .iter().any(|computer| computer.here && computer.key == service.computer));
        let Service { id, title, app, computer_name, state, .. } = service;
        // (One with a sign-in of its own is asked about before it's turned off.)
        let signs_in = app.as_ref().is_some_and(|app| app.auth != "open" && app.vault_header.is_none());
        match word("do").unwrap_or_default() {
            "sign_in" => {
                let Some(app) = app else { return Err(format!("{title} is a server in {computer_name}'s own settings. The user signs in to it there: Marketplace › Yours.")) };
                if state == "off" && !self.installations.removed_here(&app) { return Ok(Came::Said(format!("{title} is off on {computer_name}. turn_on asks the user to turn it on."))); }
                if !signs_in || state == "on" { return Ok(Came::Said(format!("{title} needs no sign-in on {computer_name}: it {}.", if state == "on" { "works" } else { "has none" }))); }
                Ok(Came::Ask(connect_draft(Some(id), None, title, app.url, app.auth == "token", false, reason)))
            }
            "turn_off" if state == "off" => Ok(Came::Said(format!("{title} is off on {computer_name} already."))),
            "turn_off" if signs_in && !requested => Ok(Came::Ask(remove_draft(id, title, true, reason))),
            "turn_off" => self.switch_now(id, title, computer_name, false).await,
            "turn_on" if state != "off" => Ok(Came::Said(format!("{title} is on already: {computer_name} {}.", match state { "sign-in" => "needs a sign-in for it, which service_change asks for with sign_in", "on" => "can use it", _ => "just can't reach it now" }))),
            // (Removed from this computer, its sign-in went too: signing in brings it back.)
            "turn_on" => match app.filter(|app| signs_in && self.installations.removed_here(app)) {
                Some(app) => Ok(Came::Ask(connect_draft(Some(id), None, title, app.url, app.auth == "token", false, reason))),
                None if requested => self.switch_now(id, title, computer_name, true).await,
                None => Ok(Came::Ask(Draft {
                    kind: KIND, key: id.clone(), title: title.clone(), quiet: false, reason, declined: format!("{title} stays off."), declined_words: "Stays off".into(),
                    payload: json!(Act::TurnOn { id, title }),
                })),
            },
            "remove" => Ok(Came::Ask(remove_draft(id, title, false, reason))),
            _ => Err("Give do: sign_in, turn_off, turn_on or remove.".into()),
        }
    }

    // Only the digest is kept. A server's configuration can contain secrets.
    // Changing the switch itself must leave this identity alone.
    fn switch_identity(&self, id: &str) -> Option<String> {
        let identity = if let Some((computer, server)) = custom::local_id(id) {
            if !self.peers.computers(&self.computer_name).iter().any(|other| other.here && other.key == computer) { return None; }
            let SettingsRead::Ok(settings) = self.config.read_settings() else { return None };
            let mut config = settings.get("mcp")?.get("servers")?.get(server)?.clone();
            let fields = config.as_object_mut()?;
            for field in ["disabled", "title", "icon", "logo", "description"] { fields.remove(field); }
            config
        } else {
            let app = self.require_app(id).ok()?;
            // Same identity as InstallationsStore::local_choice. A title,
            // icon or description update leaves that installation in place.
            json!([app.id, app.url, app.installation, self.installations.removed_here(&app)])
        };
        Some(sha256_hex(kuvo_wire::json::canonical(&identity).as_bytes()))
    }

    fn checked_switch(&self, payload: &Value) -> Result<(String, String, bool), String> {
        let act = switched(payload)?;
        if let Some(was) = payload["identity"].as_str()
            && self.switch_identity(&act.0).as_deref() != Some(was)
        {
            return Err("This service changed since, so it stays as it is.".into());
        }
        Ok(act)
    }

    /// This switch leaves the installation and any sign-in in place.
    async fn switch_now(&self, id: String, title: String, computer: String, on: bool) -> Result<Came, String> {
        let identity = self.switch_identity(&id);
        if identity.is_none() && (on || custom::local_id(&id).is_none()) {
            return Err("Kuvo couldn’t check this service. Read it again before changing it.".into());
        }
        let switched = self.switch(&id, None, on).await.map_err(message)?;
        let words = if on { format!("On again on {computer}") } else { format!("Turned off on {computer}") };
        let mut told = format!("Turned {} {title} on {computer}.", if on { "on" } else { "off" });
        if on && matches!(switched, switch::Switched::Shared(_, connection) if matches!(connection.state, fleet::ConnectionState::NotSignedIn | fleet::ConnectionState::Refused)) {
            told.push_str(" It needs the user to sign in. Use service_change with sign_in.");
        } else if !on {
            told = format!("Turned off {title} on {computer}: no agent there can use it from its next message.");
        }
        let open = Some(format!("service:{id}"));
        let act = if on { Act::TurnOn { id, title: title.clone() } } else { Act::TurnOff { id, title: title.clone() } };
        let mut payload = json!(act);
        if let Some(identity) = identity { payload["identity"] = json!(identity); }
        Ok(Came::Done(AtOnce {
            kind: KIND, title, words, line: None, look: None, undo: "Undo", show: None, changes: Vec::new(),
            open, payload,
        }, format!("{told} The user sees that here, with Undo.")))
    }

    /// Takes back what `change_service` did at once.
    pub async fn undo_service_change(&self, payload: &Value) -> Result<(), String> {
        let (id, _, on) = self.checked_switch(payload)?;
        self.switch(&id, None, !on).await.map(|_| ()).map_err(message)
    }

    /// Whether a service of the person's is off where `id` says, as far as that's known here.
    fn is_off(&self, id: &str) -> Option<bool> {
        if let Some((computer, server)) = custom::local_id(id) {
            if !self.peers.computers(&self.computer_name).iter().any(|other| other.here && other.key == computer) { return None; }
            let SettingsRead::Ok(settings) = self.config.read_settings() else { return None };
            return Some(settings.get("mcp")?.get("servers")?.get(server)?["disabled"] == true);
        }
        self.require_app(id).ok().map(|app| self.installations.unused_here(&app))
    }

    /// The person's, where a card is about one of them by its id or its address.
    fn had(&self, id: Option<&str>, url: &str) -> Option<InstalledApp> {
        self.read_state().ok()?.apps.into_iter().find(|app| id.map_or_else(|| duplicates::same_endpoint(&app.url, url), |id| app.id == id))
    }

    fn missing(&self, id: &str) -> bool {
        match custom::local_id(id) {
            Some(_) => self.is_off(id).is_none() && self.peers.computers(&self.computer_name).iter().any(|other| other.here && custom::local_id(id).is_some_and(|(computer, _)| computer == other.key)),
            None => self.require_app(id).is_err(),
        }
    }

    /// Why a card for one in Kuvo's list can't be answered: the list's isn't the one it shows.
    fn not_as_listed(&self, id: &str, digest: Option<&str>) -> Option<&'static str> {
        match self.listed_app(id) {
            None => Some(NOT_LISTED),
            Some((_, now)) => (digest != Some(&now)).then_some(LISTED_CHANGED),
        }
    }

    /// The computer a server runs on, or this one for what every computer has.
    fn where_it_runs(&self, id: &str) -> String {
        let Some((computer, _)) = custom::local_id(id) else { return self.computer_name.clone() };
        self.peers.computers(&self.computer_name).into_iter().find(|other| other.key == computer).map_or_else(|| "that computer".to_owned(), |other| other.name)
    }

    /// Why a computer can't be asked now.
    fn unreachable(&self, id: &str) -> Option<String> {
        let (key, _) = custom::local_id(id)?;
        match self.peers.computers(&self.computer_name).into_iter().find(|computer| computer.key == key) {
            Some(computer) => (!computer.available).then(|| format!("{} can’t be reached now", computer.name)),
            None => Some("That computer isn’t one of yours any more".into()),
        }
    }

    async fn service_view(&self, act: &Act) -> Result<View, String> {
        let here = &self.computer_name;
        Ok(match act {
            Act::Connect { id, digest, title, url, key } => {
                let had = self.had(id.as_deref(), url);
                let (asks, verb) = match (&had, key) {
                    (Some(app), _) if app.vault_header.is_some() => (format!("Give {title} its key?"), "Open"),
                    (Some(_), true) => (format!("Give {title} its key?"), "Enter Key"),
                    (Some(_), false) => (format!("Sign in to {title}?"), "Sign In"),
                    (None, true) => (format!("Add {title}?"), "Enter Key"),
                    (None, false) => (format!("Connect {title}?"), "Connect"),
                };
                let known = had.is_some() || id.is_some();
                let line_now = if known { host(url) } else { UNKNOWN.to_owned() };
                let stale = id.as_deref().filter(|_| had.is_none()).and_then(|id| self.not_as_listed(id, digest.as_deref()));
                View {
                    line: Some(line_now.clone()), asks: Some((asks, line_now)), verb: stale.is_none().then(|| verb.into()), stale: stale.map(str::to_owned),
                    goes: Some(match (had, id) {
                        // (Only this computer's sign-in is missing: it's the one the sheet opens at.)
                        (Some(app), _) => format!("sign-in:{}:{}", self.peers.computers(here).into_iter().find(|computer| computer.here).map(|computer| computer.key).unwrap_or_default(), app.id),
                        (None, Some(id)) => format!("service:{id}"),
                        (None, None) => format!("add-service:{url}"),
                    }),
                    note: Some(if *key { "You enter the key in Marketplace. It’s kept in your Vault, never in this chat." } else { "You sign in from Marketplace. It’s kept in your Vault, never in this chat." }.into()),
                    changes: if known { Vec::new() } else { vec![line("address", "Address", url.clone())] }, base: verb.into(), ..View::default()
                }
            }
            Act::Add { id, digest, title, url, .. } => {
                let had = self.had(id.as_deref(), url).is_some();
                let stale = if had { Some("You have it already.") } else { id.as_deref().and_then(|id| self.not_as_listed(id, digest.as_deref())) };
                let line_now = if id.is_some() { host(url) } else { UNKNOWN.to_owned() };
                View {
                    line: Some(line_now.clone()), asks: Some((format!("Add {title}?"), line_now)), verb: stale.is_none().then(|| "Add".to_owned()), stale: stale.map(str::to_owned),
                    note: Some("Every agent on your computers can use it.".into()),
                    changes: if id.is_some() { Vec::new() } else { vec![line("address", "Address", url.clone())] }, base: had.to_string(), ..View::default()
                }
            }
            Act::Command { input, title, computer, computer_name } => {
                let id = format!("local:{computer}:{title}");
                let had = self.is_off(&id).is_some();
                View {
                    line: Some(format!("Runs as a command on {computer_name}")),
                    asks: Some((format!("Add {title}?"), format!("Runs as a command on {computer_name}"))), verb: (!had).then(|| "Add".to_owned()),
                    stale: had.then(|| format!("{computer_name} has a server called {title} already.")), holds: self.unreachable(&id),
                    warning: (!had).then(|| look::what_a_command_does(input).to_owned()),
                    changes: vec![Change { style: Style::Text, ..line("command", "Command", input.clone()) }],
                    base: had.to_string(), ..View::default()
                }
            }
            Act::TurnOn { id, title } => {
                let (missing, off) = (self.missing(id), self.is_off(id));
                View {
                    line: Some("It’s off now".into()), asks: Some((format!("Turn on {title}?"), "It’s off now".into())), verb: (!missing && off != Some(false)).then(|| "Turn On".to_owned()),
                    stale: if missing { Some("It’s been removed since.".into()) } else { (off == Some(false)).then(|| "It’s on already.".to_owned()) },
                    holds: self.unreachable(id), note: Some(match custom::local_id(id) { Some(_) => "Agents there can use it again.".into(), None => format!("Agents on {here} can use it again.") }),
                    base: format!("{missing}{off:?}"), ..View::default()
                }
            }
            Act::Remove { id, title, here: only } => {
                let missing = self.missing(id) || *only && self.is_off(id) == Some(true);
                let signs_in = self.had(Some(id), "").is_some_and(|app| app.auth != "open");
                let where_from = match custom::local_id(id) {
                        Some(_) => format!("Removes it from {}", self.where_it_runs(id)),
                        None if *only => format!("Turns it off on {here}. It stays signed in."),
                        None => "Removes it from all your computers".into(),
                };
                View {
                    line: Some(where_from.clone()),
                    asks: Some((if *only { format!("Turn off {title}?") } else { format!("Remove {title}?") }, where_from)),
                    verb: (!missing).then(|| if *only { "Turn Off" } else { "Remove" }.to_owned()), reject: Some("Keep".into()), destructive: !*only,
                    warning: (signs_in && !missing && !*only).then(|| "Its sign-in is deleted. To use it again, you sign in again.".to_owned()),
                    stale: missing.then(|| if *only { "It’s off already." } else { "It’s been removed already." }.to_owned()), holds: self.unreachable(id),
                    base: missing.to_string(), ..View::default()
                }
            }
            Act::TurnOff { .. } => return Err("This was done already.".into()),
        })
    }

    async fn service_apply(&self, act: Act, answer: Answer) -> Result<Done, Refusal> {
        let here = &self.computer_name;
        match &act {
            Act::Add { url, .. } => answer.source_access(&self.home).await?.website(url).await.map_err(conflict)?,
            Act::Command { input, .. } => answer.source_access(&self.home).await?.check("shell", vec![input.clone()]).await.map_err(conflict)?,
            _ => {}
        }
        Ok(match act {
            // (An app from before `goes` answers instead of opening it.)
            Act::Connect { title, .. } => return Err(conflict(format!("Open Marketplace and connect {title} there. This card closes by itself once it’s connected."))),
            Act::Add { id, digest, title, url, name } => {
                let id = match id {
                    Some(id) => {
                        let (app, now) = self.listed_app(&id).ok_or_else(|| conflict(NOT_LISTED))?;
                        if digest.as_ref() != Some(&now) { return Err(conflict(LISTED_CHANGED)); }
                        done(self.add_catalog_app(&app, &json!({})).await).map_err(refusal)?;
                        let kept = self.require_app(&id).map_err(refusal)?;
                        self.connections.enable_here(&kept).await.map_err(|error| refusal(conn_pair(error)))?;
                        id
                    }
                    None => {
                        let mut body = json!({ "input": url, "signInAll": true });
                        if let Some(name) = name { body["title"] = json!(name); }
                        let added = done(self.custom(&answer.request, &body).await).map_err(refusal)?;
                        str_at(&added, "id").to_owned()
                    }
                };
                Done { line: format!("You added {title}."), words: format!("Added. {NEXT}"), open: Some(format!("service:{id}")), told: format!("Added {title} for every agent on the user's computers, from its next message."), ..Done::default() }
            }
            Act::Command { input, title, computer, computer_name } => {
                let added = done(self.local_on(&computer, "add-local", json!({ "input": input, "title": title })).await).map_err(refusal)?;
                Done {
                    line: format!("You added {title} to {computer_name}."), words: format!("Added to {computer_name}. Agents there can use it from their next message."),
                    open: added["id"].as_str().map(|id| format!("service:{id}")), told: format!("Added the MCP server {title} on {computer_name}. Agents there can use it from their next message. service_read says whether it runs."), ..Done::default()
                }
            }
            Act::TurnOn { id, title } => {
                let now = self.switch(&id, None, true).await.map_err(refusal)?;
                let asks = matches!(now, switch::Switched::Shared(_, connection) if matches!(connection.state, fleet::ConnectionState::NotSignedIn | fleet::ConnectionState::Refused));
                let (words, told) = if asks {
                    ("Turned on. It needs you to sign in.".to_owned(), format!("Turned on {title}, but it needs the user to sign in: service_change asks for that with sign_in."))
                } else {
                    ("Turned on. Agents can use it from their next message.".to_owned(), format!("Turned on {title}. Agents can use it from their next message."))
                };
                Done { line: format!("You turned on {title}."), brief: Some(format!("On {}", self.where_it_runs(&id))), words, open: Some(format!("service:{id}")), told, ..Done::default() }
            }
            Act::Remove { id, title, here: true } => {
                self.switch(&id, None, false).await.map_err(refusal)?;
                Done { line: format!("You turned off {title} on {here}."), brief: Some(format!("On {here}")), words: "Turned off".into(), open: Some(format!("service:{id}")), told: format!("Turned off {title} on {here}. It stays signed in."), ..Done::default() }
            }
            Act::Remove { id, title, here: false } => {
                let from = if custom::local_id(&id).is_some() { format!("From {}", self.where_it_runs(&id)) } else { "From all your computers".into() };
                let removed = match custom::local_id(&id) {
                    Some((computer, server)) => self.local_on(computer, "remove-local", json!({ "server": server })).await,
                    None => self.remove_app_scope(&id, "all").await,
                };
                done(removed).map_err(refusal)?;
                Done { line: format!("You removed {title}."), brief: Some(from), words: "Removed".into(), told: format!("Removed {title}. No agent can use it any more."), ..Done::default() }
            }
            Act::TurnOff { .. } => return Err(conflict("This was done already.")),
        })
    }
}

fn add_draft(act: Act, key: &str, title: String, reason: Option<String>) -> Draft {
    Draft { kind: KIND, key: key.into(), declined: format!("{title} wasn't added."), title, declined_words: "Not added".into(), quiet: false, reason, payload: json!(act) }
}

fn connect_draft(id: Option<String>, digest: Option<String>, title: String, url: String, key: bool, new: bool, reason: Option<String>) -> Draft {
    Draft {
        kind: KIND, key: id.clone().unwrap_or_else(|| url.clone()), title: title.clone(), quiet: false, reason,
        declined: if new { format!("{title} wasn't added.") } else { format!("The user didn't sign in to {title}.") }, declined_words: if new { "Not added" } else { "Not signed in" }.into(),
        payload: json!(Act::Connect { id, digest, title, url, key }),
    }
}

fn remove_draft(id: String, title: String, here: bool, reason: Option<String>) -> Draft {
    Draft {
        kind: KIND, key: id.clone(), title: title.clone(), quiet: false, reason, declined: format!("{title} stays as it is."), declined_words: "Kept".into(),
        payload: json!(Act::Remove { id, title, here }),
    }
}

/// The services' kind of proposal.
pub struct ServiceProposals(pub Arc<MarketplaceService>);

impl ProposalKind for ServiceProposals {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(async move { self.0.service_view(&act_of(payload)?).await })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move { self.0.service_apply(act_of(payload).map_err(conflict)?, answer).await })
    }

    fn undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            let (id, title, on) = self.0.checked_switch(payload).map_err(conflict)?;
            self.0.switch(&id, None, !on).await.map_err(refusal)?;
            let state = if on { "off" } else { "on" };
            Ok(Done {
                line: format!("You turned {title} {state} again."), words: format!("Turned {state} again"), told: format!("The user undid that: {title} is {state} again."),
                open: Some(format!("service:{id}")), ..Done::default()
            })
        })
    }

    fn with_message<'a>(&'a self, payload: &'a Value, back: bool, _left: Option<&'a Value>) -> Later<'a, Result<Option<Value>, Refusal>> {
        Box::pin(async move {
            let (id, _, on) = self.0.checked_switch(payload).map_err(conflict)?;
            let want = on != back;
            if self.0.is_off(&id) == Some(!want) { return Ok(None); }
            self.0.switch(&id, None, want).await.map(|_| Some(Value::Null)).map_err(refusal)
        })
    }

    fn past(&self, payload: &Value) -> Option<String> {
        let (id, _, on) = switched(payload).ok()?;
        if self.0.missing(&id) { return Some("Removed since".into()); }
        if self.0.checked_switch(payload).is_err() { return Some("Changed since".into()); }
        (self.0.is_off(&id) == Some(on)).then(|| if on { "Turned off since".into() } else { "Turned on since".into() })
    }

    fn settled<'a>(&'a self, payload: &'a Value) -> Later<'a, Option<Done>> {
        Box::pin(async move {
            let Act::Connect { id, title, url, .. } = act_of(payload).ok()? else { return None };
            let app = self.0.had(id.as_deref(), &url)?;
            if self.0.connections.connection_state(&app).await != "ready" { return None; }
            let here = &self.0.computer_name;
            Some(Done {
                line: format!("You connected {title}."), words: format!("Connected. {NEXT}"), brief: Some(host(&app.url)), open: Some(format!("service:{}", app.id)),
                told: format!("The user connected {title}: agents on {here} can use it from their next message."), ..Done::default()
            })
        })
    }
}
