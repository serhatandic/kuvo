//! The stand-in's Permissions, as a box describes it (`kuvo_protocol::settings_pages::permissions`)
//! from what a test says of the computers: how new sessions start on them, and your own rules.

use kuvo_protocol::approval::{Asks, FIRST};
use kuvo_protocol::settings_pages::damaged;
use kuvo_protocol::settings_pages::every_account::Standing;
use kuvo_protocol::settings_pages::permissions::{self as page, Agent, Asked, Computer, Counts, Now, Rules, Week};
use serde_json::{Value, json};

use super::super::work_bars::Here;

/// One of the computers.
#[derive(Clone, Debug, Default)]
pub struct Its {
    pub id: String,
    /// "This Mac", or the other's name.
    pub name: String,
    /// How sessions start there, where that's its own.
    pub own: Option<String>,
    /// Its Kuvo is from before that.
    pub older: bool,
    /// What was chosen for it waits until it's back.
    pub waits: bool,
}

impl Its {
    pub fn new(id: &str, name: &str) -> Its {
        Its { id: id.into(), name: name.into(), ..Its::default() }
    }
}

#[derive(Clone, Debug)]
pub struct Permissions {
    /// This one first; none: it's the only one.
    pub computers: Vec<Its>,
    /// As this computer's settings have them.
    pub rules: Value,
    pub agents: Vec<Agent<'static>>,
    /// What was asked this week, whatever the rules come to for it.
    pub asked: Vec<Asked>,
    /// What each computer told of it.
    pub told: Vec<Counts<'static>>,
    /// What was stopped a moment ago.
    pub stopped: Vec<String>,
    /// The computer's approvals can't be read.
    pub start_unread: bool,
    /// Why nothing chosen can be saved.
    pub unsaved: Option<String>,
}

pub const CLAUDE: Agent = Agent { name: "Claude Code", asks: Asks::EVERYTHING };
pub const CODEX: Agent = Agent { name: "Codex", asks: Asks { before: &["shell", "edit"], looks: false } };
pub const GROK_BUILD: Agent = Agent { name: "Grok Build", asks: Asks::NOTHING };
pub const ANTIGRAVITY: Agent = Agent { name: "Antigravity", asks: Asks { before: &["shell", "edit", "webfetch"], looks: false } };

/// A rule as the settings keep it.
pub fn rule(action: &str, resource: &str, effect: &str) -> Value {
    json!({ "action": action, "resource": resource, "effect": effect })
}

/// Something asked for this week.
pub fn asked(action: &str, resource: &str, times: u64, projects: &[&str]) -> Asked {
    Asked { action: action.into(), resource: resource.into(), times, projects: projects.iter().map(|each| (*each).to_owned()).collect(), elsewhere: false, now: Now::Still }
}

/// What the computer called `name` told of what was asked on it.
pub const fn counts(name: &'static str, standing: Standing<'static>, known: bool) -> Counts<'static> {
    Counts { id: name, name, standing, known, unread: false }
}

impl Default for Permissions {
    fn default() -> Self {
        Permissions { computers: Vec::new(), rules: json!([rule("shell", "git push *", "ask"), rule("shell", "npm test *", "allow")]), agents: vec![CLAUDE, CODEX], asked: vec![asked("shell", "npm run build *", 31, &["web-shop"]), asked("shell", "gh pr view *", 18, &["web-shop", "newsletter"])], told: vec![counts("This Mac", Standing::Answers, true)], stopped: Vec::new(), start_unread: false, unsaved: None }
    }
}

impl Permissions {
    pub(super) fn page(&self, start: &Here) -> Value {
        let computers: Vec<Computer> = self.computers.iter().enumerate().map(|(ix, its)| Computer { id: &its.id, name: &its.name, here: ix == 0, own: its.own.as_deref(), older: its.older, waits: its.waits }).collect();
        let rules = Rules::Are(self.rules.as_array().map(Vec::as_slice).unwrap_or_default());
        let file = "/Users/sam/.kuvo-code/box/approval.json";
        let mode = if self.start_unread { Err(damaged::card(&page::damaged("this Mac", file, Some(format!("file://{file}")), None))) } else { Ok(start.default.as_str()) };
        let own = self.rules.as_array().map(Vec::as_slice).unwrap_or_default();
        let asked: Vec<Asked> = self.asked.iter().map(|each| {
            let now = match page::effect(own, &each.action, &each.resource) {
                None => Now::Still,
                Some("allow") if self.stopped.contains(&page::asked_id(&each.action, &each.resource)) => Now::Stopped { until: i64::MAX },
                Some(_) => Now::Settled,
            };
            Asked { now, ..each.clone() }
        }).collect();
        page::page(&computers, mode, rules, Some(&self.agents), &Week { asked: &asked, computers: &self.told })
    }

    fn keep(&mut self, action: &str, resource: &str, effect: Option<&str>) {
        let rules = self.rules.as_array().map(Vec::as_slice).unwrap_or_default();
        self.rules = json!(page::with(rules, action, resource, effect));
    }

    /// A row's change, one of its choices.
    pub(super) fn change(&mut self, start: &mut Here, id: &str, picked: &str) {
        if id == page::START {
            start.default = picked.to_owned();
            start.full_access |= picked == "fullAccess";
        } else if let Some(key) = id.strip_prefix("start:") {
            if let Some(its) = self.computers.iter_mut().find(|its| its.id == key) {
                its.own = (picked != page::SAME).then(|| picked.to_owned());
            }
        } else if let Some((action, resource)) = page::rule_of(id) {
            self.keep(&action, &resource, (picked != page::REMOVE).then_some(picked));
        }
    }

    /// What a row offers, done; the words on a field that can't be taken.
    pub(super) fn act(&mut self, start: &Here, row: &str, action: &str, values: &Value) -> Result<(), (u16, Value)> {
        if let Some((what, resource)) = page::asked_of(row) {
            let stops = action == page::STOP;
            self.keep(&what, &resource, stops.then_some("allow"));
            self.stopped.retain(|each| each != row);
            if stops {
                self.stopped.push(row.to_owned());
            }
            return Ok(());
        }
        if let Some(key) = action.strip_prefix("on-") {
            if let Some(its) = self.computers.iter_mut().find(|its| its.id == key) {
                its.own = Some(if start.default.is_empty() { FIRST.to_owned() } else { start.default.clone() });
            }
            return Ok(());
        }
        let does = values["does"].as_str().unwrap_or_default();
        let field = format!("which-{does}");
        let resource = page::typed(does, values[&field].as_str().unwrap_or_default())
            .map_err(|words| (400, json!({ "message": words, "fields": [{ "id": field, "words": words, "tone": "warning" }] })))?;
        self.keep(does, &resource, values["effect"].as_str());
        Ok(())
    }

    pub(super) fn check(values: &Value) -> Value {
        let does = values["does"].as_str().unwrap_or_default();
        json!({ "fields": [], "ready": page::typed(does, values[format!("which-{does}")].as_str().unwrap_or_default()).is_ok() })
    }
}
