//! Accounts on all your computers as one page (`kuvo/settings/every-account`), as the box makes it
//! (`box/crates/kuvo_services/src/settings/every_account.rs`) from what each computer tells of its
//! own: here, from the stand-in's own accounts and those of the computers beside it. What's done to
//! an account is done on each of them.

use kuvo_box::Result;
use kuvo_box::transport::{Request, Response};
use kuvo_protocol::settings_pages::every_account::{SECTION, Computer, Standing, page, sheet_after_install};
use serde_json::{Value, json};

use super::pages::stamped;
use super::{Settings, signed_in};
use crate::stand_in::{StandIn, answer, decoded};

/// How one of your other computers stands, for its accounts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum How {
    #[default]
    Answers,
    Checking,
    /// Since when, as a sentence ends ("at 14:05").
    Away(Option<String>),
    Older,
}

/// One of your other computers, and what it last told of its accounts.
#[derive(Clone, Debug)]
pub struct Theirs {
    key: String,
    name: String,
    rental: bool,
    how: How,
    last: Option<Value>,
}

/// An account as a test gives it to a computer: of the agent `agent` (its own account's id), added
/// beside its own where it has a `label`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Own<'a> {
    pub agent: &'a str,
    pub label: Option<&'a str>,
    pub who: &'a str,
    pub plan: Option<&'a str>,
    /// Its sign-in ended.
    pub ended: bool,
}

impl Settings {
    /// Its coding agents' accounts are these, and the agents `installed` are there besides; the
    /// rest aren't installed, and no provider is signed in.
    pub fn accounts_are(&mut self, accounts: &[Own], installed: &[&str]) {
        let mut ready: Vec<&str> = accounts.iter().map(|own| own.agent).collect();
        ready.extend(installed.iter().filter(|id| **id == "opencode-agent"));
        self.agents_stand(&ready, installed);
        for account in &mut self.engine {
            account["connections"] = json!([]);
        }
        self.ended.clear();
        for own in accounts {
            let Some(at) = self.agents.iter().position(|agent| agent["id"] == own.agent) else { continue };
            let mut account = self.agents[at].clone();
            let name = account["name"].as_str().unwrap_or_default().to_owned();
            let short = [own.plan, Some(own.who), own.label].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            account["connections"] = signed_in(own.who, "oauth");
            let said = account["metadata"].as_object_mut().expect("what's known of it");
            said.insert("accountName".into(), json!(format!("{name} · {short}")));
            said.insert("accountShortName".into(), json!(short));
            said.remove("plan");
            // (As each agent's own account is on a computer: signed out, or taken out of Kuvo, from here.)
            said.insert("signsOut".into(), json!(true));
            said.insert("removable".into(), json!(true));
            if let Some(plan) = own.plan {
                said.insert("plan".into(), json!(plan));
            }
            if own.ended {
                said.insert("signInEnded".into(), json!(true));
            }
            let Some(label) = own.label else {
                self.agents[at] = account;
                continue;
            };
            let id = label.to_lowercase();
            said.insert("accountID".into(), json!(id));
            said.insert("accountLabel".into(), json!(label));
            account["id"] = json!(format!("{}@{id}", own.agent));
            account["name"] = json!(format!("{name} · {label}"));
            let ways = self.ways_of(true, own.agent);
            self.ways.extend(ways.map(|ways| (format!("agents:{}@{id}", own.agent), ways)));
            self.agents.insert(at + 1, account);
        }
    }

    /// OpenCode is signed in to exactly these of its providers: each its id, its name, how ("key",
    /// "oauth", or "ended" for one whose subscription ended) and the name of each key or sign-in.
    pub fn providers_are(&mut self, providers: &[(&str, &str, &str, &[&str])]) {
        self.engine.retain(|account| !providers.iter().any(|(id, ..)| account["id"] == *id));
        for account in &mut self.engine {
            account["connections"] = json!([]);
        }
        for (id, name, how, labels) in providers {
            let ended = *how == "ended";
            let method = if *how == "key" { "key" } else { "oauth" };
            let connections: Vec<Value> = labels.iter().enumerate().map(|(at, label)| {
                let mut connection = json!({ "type": "credential", "id": format!("cred_{id}_{at}"), "method": method, "label": label });
                if ended {
                    connection["status"] = json!({ "status": "needs_auth" });
                }
                connection
            }).collect();
            self.engine.push(json!({ "id": id, "name": name, "methods": [], "connections": connections, "metadata": { "subscriptionEnded": ended } }));
            self.ways.entry((*id).to_owned()).or_insert_with(|| json!({ "methods": [{ "type": method, "id": "browser", "label": "Sign in" }], "environment": [], "hint": "Sign in" }));
        }
    }

    /// One of OpenCode's providers is signed in to with a key by this name.
    pub fn provider_key(&mut self, provider: &str, name: &str) {
        self.connect(false, provider, "key", name);
    }
}

impl StandIn {
    /// Changes its accounts and settings, as they'd stand on its computer.
    pub fn settings(&self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.state().settings);
    }

    /// Accounts across this computer and `others` (key and name) are one page, as a box of this
    /// release has it. Each other computer is beside it, answering.
    pub fn tell_accounts(&self, others: &[(&str, &str)]) {
        let theirs = others.iter().map(|(key, name)| {
            let peer = self.peer_box(key).unwrap_or_else(|| Self::machine(self.inner.replies, name));
            self.state().peers.insert((*key).into(), peer);
            Theirs { key: (*key).into(), name: (*name).into(), rental: false, how: How::Answers, last: None }
        }).collect();
        self.state().settings.every_account = Some(theirs);
    }

    fn change_theirs(&self, key: &str, change: impl FnOnce(&mut Theirs)) {
        if let Some(theirs) = self.state().settings.every_account.iter_mut().flatten().find(|theirs| theirs.key == key) {
            change(theirs);
        }
    }

    /// How the computer `key` stands from now on; what it told until now stays known.
    pub fn accounts_stand(&self, key: &str, how: How) {
        self.every_account();
        self.change_theirs(key, |theirs| theirs.how = how);
    }

    /// The computer `key` never told of its accounts.
    pub fn accounts_never_told(&self, key: &str) {
        self.change_theirs(key, |theirs| theirs.last = None);
    }

    /// The computer `key` is a rented one.
    pub fn accounts_rented(&self, key: &str) {
        self.change_theirs(key, |theirs| theirs.rental = true);
    }

    fn accounts_catalog(&self) -> std::result::Result<Value, Option<String>> {
        self.asked(Request::get("kuvo/accounts/catalog?layout=rows"))
    }

    /// How a coding agent's own account (its id) stands on it, as its Accounts says it.
    pub fn agent_stands(&self, agent: &str) -> String {
        let catalog = self.accounts_catalog().unwrap_or(Value::Null);
        let row = catalog["agents"].as_array().into_iter().flatten().find(|row| row["id"] == agent);
        row.and_then(|row| row["state"].as_str()).unwrap_or_default().to_owned()
    }

    /// The page as the box makes it now; none where it isn't told of.
    pub(in crate::stand_in) fn every_account(&self) -> Option<Value> {
        let mut theirs = self.state().settings.every_account.clone()?;
        let mut catalog = self.accounts_catalog().unwrap_or(Value::Null);
        let down = catalog["agentsDown"].take();
        for each in theirs.iter_mut().filter(|each| each.how == How::Answers) {
            each.last = self.peer_box(&each.key).and_then(|peer| peer.accounts_catalog().ok());
        }
        self.state().settings.every_account = Some(theirs.clone());
        let list = |catalog: &Value, side: &str| catalog[side].as_array().cloned().unwrap_or_default();
        let unread = |catalog: &Value| catalog["engineDown"]["message"].as_str().filter(|_| catalog["engineDown"]["reason"] != "providersRefreshing").map(str::to_owned);
        let mut told = vec![(list(&catalog, "agents"), list(&catalog, "engine"), unread(&catalog))];
        told.extend(theirs.iter().map(|each| each.last.as_ref().map_or_else(Default::default, |last| (list(last, "agents"), list(last, "engine"), unread(last)))));
        let mut computers = vec![Computer { id: HERE, name: "This Mac", here: true, rental: false, standing: Standing::Answers, rows: Some(&told[0].0), apart: &told[0].1, unread: told[0].2.as_deref(), down: down.is_object() }];
        computers.extend(theirs.iter().zip(&told[1..]).map(|(each, told)| Computer {
            id: &each.key,
            name: &each.name,
            here: false,
            rental: each.rental,
            standing: match &each.how {
                How::Answers => Standing::Answers,
                How::Checking => Standing::Checking,
                How::Away(was) => Standing::Away(was.as_deref()),
                How::Older => Standing::Older,
            },
            rows: each.last.is_some().then_some(&told.0[..]),
            apart: &told.1,
            unread: told.2.as_deref(),
            down: false,
        }));
        Some(stamped(page(&computers, &down)))
    }

    pub(super) fn every_account_route(&self, method: &str, segments: &[&str], body: &Value) -> Option<Result<Response>> {
        let ["kuvo", "settings", SECTION, rest @ ..] = segments else { return None };
        if self.state().down {
            return Some(Err(kuvo_box::Error::Unreachable("The computer is away.".into())));
        }
        let page = self.every_account()?;
        let refused = |status: u16, words: &str| Some(answer(status, json!({ "message": words })));
        let (id, action) = match (method, rest) {
            ("GET", [] | ["events"]) => return Some(answer(200, page)),
            ("POST", [id, action] | [id, action, "check"]) => (decoded(id), decoded(action)),
            _ => return None,
        };
        let Some(row) = page["groups"].as_array()?.iter().flat_map(|group| group["rows"].as_array().into_iter().flatten()).find(|row| row["id"] == id.as_str()).cloned() else {
            return refused(404, "That isn’t on this page now.");
        };
        let offered = row["actions"].as_array().into_iter().flatten()
            .flat_map(|each| std::iter::once(each).chain(each["menu"].as_array().into_iter().flatten()))
            .find(|each| each["id"] == action.as_str());
        let Some(offered) = offered else { return refused(404, "That isn’t offered now.") };
        if rest.len() == 3 {
            return Some(answer(200, json!({ "fields": [], "ready": true })));
        }
        if let Some(why) = offered["can"]["why"].as_str() {
            return refused(403, why);
        }
        Some(match self.change_everywhere(&row, &action, &body["values"]) {
            Ok(next) => {
                let mut page = self.every_account()?;
                if let Some(sheet) = next {
                    page["nextAction"] = json!({ "row": id, "action": action, "accountAction": sheet });
                }
                answer(200, page)
            }
            Err((status, why)) => answer(status, json!({ "message": why.unwrap_or_else(|| "That couldn’t be done.".into()) })),
        })
    }

    /// What `action` of `row` does, on each computer it's for; the sheet that comes next, if one does.
    fn change_everywhere(&self, row: &Value, action: &str, values: &Value) -> std::result::Result<Option<Value>, (u16, Option<String>)> {
        if action == "startAgents" {
            return self.account_change(action, None, &Value::Null).map(|()| None);
        }
        let at = |key: &str| if key == HERE { Some(self.clone()) } else { self.peer_box(key) };
        let mark = row["mark"].as_str().unwrap_or_default();
        let installs = match action.split_once('@') {
            Some(("signIn", computer)) => Some((mark, computer)),
            _ if action == "signIn" => Some((mark, HERE)),
            _ => action.strip_prefix("add-").map(|service| (service, values["computer"].as_str().unwrap_or(HERE))),
        };
        if let Some((service, key)) = installs {
            let computer = at(key).ok_or((400, None))?;
            let agents = |computer: &StandIn| computer.accounts_catalog().ok().and_then(|catalog| catalog["agents"].as_array().cloned()).unwrap_or_default();
            let agent = agents(&computer).into_iter().find(|row| row["side"] != "engine" && row["added"] != true && row["service"] == service).ok_or((404, None))?;
            computer.account_change("install", agent["id"].as_str(), &Value::Null)?;
            let rows = agents(&computer);
            let name = self.state().settings.every_account.iter().flatten().find(|each| each.key == key).map_or("This Mac".to_owned(), |each| each.name.clone());
            // (Its sheet is for the app here, whichever computer it signs in on.)
            return Ok(sheet_after_install(&Computer { id: key, name: &name, here: key == HERE, rental: false, standing: Standing::Answers, rows: Some(&rows), apart: &[], unread: None, down: false }, service));
        }
        for on in row["value"]["on"].as_array().into_iter().flatten() {
            let does = if action == "rename" { on["rename"].as_bool().filter(|can| *can).map(|_| "rename") } else { on["out"].as_str() };
            let answering = on["computer"] == HERE || self.state().settings.every_account.iter().flatten().any(|each| on["computer"] == each.key.as_str() && each.how == How::Answers);
            if let (Some(does), Some(computer), true) = (does, on["computer"].as_str().and_then(at), answering) {
                computer.account_change(does, on["account"].as_str(), &values["label"])?;
            }
        }
        Ok(None)
    }
}

/// This computer, as its own setup knows it.
const HERE: &str = "key_stand_in";
