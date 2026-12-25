//! How much a conversation's agent does on its own (PROTOCOL.md, "Approval"): Ask First, Accept
//! Edits, Auto and Full Access, kept with the conversation, and the engine's rules made for each
//! with this computer's Settings › Permissions, so a Don't Allow there holds in every one.
//!
//! Auto needs the sandbox; this box runs none yet, so a conversation set to Auto asks first, and
//! says why. Full Access is had once you confirmed it here.

use std::path::{Path, PathBuf};

use kuvo_store::new_sessions::Start;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// How much a conversation's agent does on its own, least first.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Approval {
    AskFirst,
    AcceptEdits,
    Auto,
    FullAccess,
}

impl Approval {
    pub fn of(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::AskFirst => "askFirst",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::FullAccess => "fullAccess",
        }
    }

    /// Whether rules made for it ask before commands (Ask First and Accept Edits do).
    pub fn asks_before_commands(self) -> bool {
        matches!(self, Self::AskFirst | Self::AcceptEdits)
    }
}

/// One of the engine's rules: what it's for, where, and what it does (`allow`, `ask`, `deny`, or
/// one a newer engine has, held back as a deny is, and kept as it is).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: String,
}

impl Rule {
    pub fn new(action: &str, resource: &str, effect: &str) -> Self {
        Self {
            action: action.into(),
            resource: resource.into(),
            effect: effect.into(),
        }
    }

    /// A rule as the engine has it, or none for what isn't one.
    pub fn of(value: &Value) -> Option<Self> {
        let rule = Self::deserialize(value).ok()?;
        (!rule.effect.is_empty()).then_some(rule)
    }

    /// Every one of `values` a rule, or none.
    pub fn all(values: &[Value]) -> Option<Vec<Self>> {
        values.iter().map(Self::of).collect()
    }

    /// What it holds back: Don't Allow, or one this box doesn't know.
    pub fn holds_back(&self) -> bool {
        self.effect != "allow" && self.effect != "ask"
    }

    /// A folder a conversation may work in, of its own: not one Settings allows.
    pub fn is_particular(&self) -> bool {
        self.action == "external_directory" && self.effect == "allow" && self.resource != "*" && !kuvo_store::agent_rules::is_yours(&self.resource)
    }

    fn is_outside(&self) -> bool {
        self.action == "external_directory" && self.resource == "*"
    }
}

/// What Ask First asks about.
const ASK_FIRST: &[&str] = &[
    "edit",
    "write",
    "patch",
    "shell",
    "webfetch",
    "external_directory",
    "kuvo_browser_save_pdf",
    "kuvo_browser_upload",
    "kuvo_watch_for_change",
];
const EDITS: &[&str] = &["edit", "write", "patch"];

/// What Auto and Full Access never hold the agent for: reading a `.env` and carrying on after the
/// same call again and again.
fn never_held() -> [Rule; 3] {
    [
        Rule::new("read", "*.env", "allow"),
        Rule::new("read", "*.env.*", "allow"),
        Rule::new("doom_loop", "*", "allow"),
    ]
}

fn asks_for(rules: &[Rule], action: &str) -> bool {
    rules
        .iter()
        .any(|rule| rule.action == action && rule.resource == "*" && rule.effect == "ask")
}

/// A conversation's rules made again from its approval (it asks first where it asks before
/// commands), with its own folders, and your own rules in Settings › Permissions (`settings`) as
/// they are now, which hold in every mode.
pub fn refreshed_rules(current: &[Rule], settings: &[Rule]) -> Vec<Rule> {
    let person = kuvo_os::platform::person_home();
    let held: Vec<Rule> = kuvo_store::agent_rules::held(settings.iter().map(|rule| (rule.action.as_str(), rule.resource.as_str(), rule.effect.as_str())), person.as_deref())
        .into_iter().map(|rule| Rule { action: rule.action, resource: rule.resource, effect: rule.effect }).collect();
    let mut made: Vec<Rule> = if asks_for(current, "shell") {
        let everywhere = settings
            .iter()
            .rev()
            .find(|rule| rule.is_outside())
            .is_some_and(|rule| rule.effect == "allow");
        ASK_FIRST
            .iter()
            .filter(|action| everywhere || **action != "external_directory")
            .map(|action| Rule::new(action, "*", "ask"))
            .collect()
    } else {
        Vec::new()
    };
    // (Rules made before Settings' folders were told from its own have those spelled as its own.)
    let same = |rules: &[Rule], own: &Rule| {
        rules.iter().any(|rule| rule.action == own.action && rule.resource.strip_suffix('*') == Some(&own.resource))
    };
    made.extend(
        current
            .iter()
            .filter(|rule| rule.is_particular() && (same(current, rule) || !same(&held, rule)))
            .cloned(),
    );
    made.extend(held);
    made
}

/// Why one can't be had here now, as a word a client maps and in words.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unavailable {
    pub reason: &'static str,
    pub why: &'static str,
}

const WINDOWS: &str = "Coming soon on Windows.";
/// Why Auto can't be had elsewhere: it's left out of this version.
const NOT_IN_THIS_VERSION: &str = "Auto isn't available in this version.";

/// A conversation's approval as it's kept: the one kept with it (`stored`), what its rules are
/// made for (`applied`), and what it comes to here now (`effective`, `held` why that's less).
#[derive(Clone, Debug)]
pub struct Kept {
    pub approval: Approval,
    pub stored: bool,
    pub applied: Option<Approval>,
    pub effective: Approval,
    pub held: Option<Unavailable>,
    /// A conversation a client made that waits for the box to keep its approval.
    pub pending: bool,
}

/// This computer's approvals: what you confirmed and how sessions start, and its
/// Settings › Permissions.
#[derive(Clone)]
pub struct Approvals {
    home: PathBuf,
    /// On a machine, its settings are its own only once their file is there.
    owns_settings_by_file: bool,
    is_mac: bool,
}

impl Approvals {
    pub fn new(home: &Path, is_mac: bool) -> Self {
        Self {
            home: home.to_owned(),
            owns_settings_by_file: !is_mac,
            is_mac,
        }
    }

    fn kept(&self) -> Map<String, Value> {
        kuvo_store::new_sessions::approvals(&self.home)
    }

    /// Full Access and permission to start work remotely are one durable change when both are given.
    pub fn change_access(&self, full: Option<bool>, other: Option<bool>) -> std::io::Result<()> {
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| {
            if let Some(on) = full {
                let mut start = Start::of(kept);
                // (Only here: the other computers go on as they are.)
                if !on && start.here() == Approval::FullAccess.word() {
                    start.own = Some(Approval::AskFirst.word().into());
                    start.keep(kept);
                }
                kept.insert("fullAccess".into(), json!(on));
            }
            if let Some(on) = other {
                kept.insert("otherComputers".into(), json!(on));
            }
        })
    }

    /// Whether your other computers may start work here: until you say, off on a Mac, on for a
    /// machine.
    pub fn other_computers_allowed(&self) -> bool {
        match kuvo_store::new_sessions::read_approvals(&self.home) {
            Ok(kept) => kept.get("otherComputers").and_then(Value::as_bool).unwrap_or(!self.is_mac),
            Err(error) => {
                eprintln!("Kuvo could not read approval for work from other computers: {error}");
                false
            }
        }
    }

    /// How new sessions start.
    pub fn start(&self) -> std::io::Result<Start> {
        kuvo_store::new_sessions::start(&self.home)
    }

    /// This computer's own way to start sessions; none: as on every computer.
    pub fn start_here(&self, mode: Option<&str>) -> std::io::Result<()> {
        kuvo_store::new_sessions::change_start(&self.home, |start| start.own = mode.map(str::to_owned))
    }

    /// Whether you confirmed Full Access on this computer.
    pub fn full_access_allowed(&self) -> bool {
        self.kept().get("fullAccess") == Some(&Value::Bool(true))
    }

    /// The approval a new conversation here gets where nothing says, as Settings › Permissions has
    /// it: Ask First until you choose.
    pub fn default_approval(&self) -> Approval {
        let kept = self.kept();
        let wanted = kept
            .get("last")
            .and_then(Approval::of)
            .filter(|last| {
                *last != Approval::FullAccess || kept.get("fullAccess") == Some(&Value::Bool(true))
            })
            .unwrap_or(Approval::AskFirst);
        if wanted == Approval::Auto {
            Approval::AskFirst
        } else {
            wanted
        }
    }

    /// What a new bot here works with: Full Access, which making one confirms for this computer,
    /// unless you turned it off here. How your own sessions start stays as it is.
    pub fn for_new_bot(&self) -> std::io::Result<Approval> {
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| {
            let start = Start::of(kept);
            let on = kept.entry("fullAccess").or_insert(json!(true)) == &json!(true);
            if Start::of(kept).here() != start.here() {
                start.keep(kept);
            }
            on
        }).map(|on| if on { Approval::FullAccess } else { self.default_approval() })
    }

    /// What one would work with, before it's made.
    pub fn of_new_bot(&self) -> Approval {
        if self.kept().get("fullAccess") == Some(&Value::Bool(false)) { self.default_approval() } else { Approval::FullAccess }
    }

    /// When this box first kept approvals for new conversations (kept the first time it's asked).
    pub fn since(&self) -> std::io::Result<f64> {
        if let Some(since) = self.kept().get("since").and_then(Value::as_f64) {
            return Ok(since);
        }
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| {
            if let Some(since) = kept.get("since").and_then(Value::as_f64) {
                return since;
            }
            // (Nobody chose how sessions start here yet: the setup's choice counts, once it has one.)
            if !kept.contains_key("last") {
                kept.entry("everywhere").or_insert(Value::Null);
            }
            let now = kuvo_store::now_ms();
            kept.insert("since".into(), json!(now));
            now as f64
        })
    }

    /// A read has no way to undo the failed initialization: no conversation
    /// can be classified as predating approvals while it cannot be recorded.
    pub(crate) fn since_for_read(&self) -> f64 {
        self.since().unwrap_or_else(|error| {
            eprintln!("Kuvo could not keep the approvals start time: {error}");
            0.0
        })
    }

    /// Whether `approval` can be had here now.
    pub fn unavailable(&self, approval: Approval) -> Option<Unavailable> {
        match approval {
            Approval::FullAccess if !self.full_access_allowed() => Some(Unavailable {
                reason: "fullAccessOff",
                why: kuvo_protocol::approval::FULL_ACCESS_OFF,
            }),
            // (Windows' words only on Windows: elsewhere, why it is so there.)
            Approval::Auto if cfg!(windows) => Some(Unavailable {
                reason: "windows",
                why: WINDOWS,
            }),
            Approval::Auto => Some(Unavailable {
                // COMPAT(2027-03-11): (since 2026-11-30) the shared wire enum uses this legacy code for Auto.
                // Goes after all supported clients and peers understand the replacement Auto code.
                reason: "sandbox",
                why: NOT_IN_THIS_VERSION,
            }),
            _ => None,
        }
    }

    /// What `wanted` comes to here now, and why it's less.
    pub fn effective(&self, wanted: Approval) -> (Approval, Option<Unavailable>) {
        let mut approval = wanted;
        let mut held = None;
        if approval == Approval::FullAccess
            && let Some(not) = self.unavailable(approval)
        {
            held = Some(not);
            approval = Approval::Auto;
        }
        if approval == Approval::Auto {
            approval = Approval::AskFirst;
        }
        (approval, held)
    }

    fn local_settings(&self) -> Option<Value> {
        let settings = kuvo_store::settings::load(&self.home, self.is_mac).ok()?;
        if self.owns_settings_by_file && settings.is_none() {
            return None;
        }
        Some(Value::Object(settings.unwrap_or_default()))
    }

    /// This box's Settings › Permissions, or none where they can't be read or aren't its own yet.
    pub fn permissions_here(&self) -> Option<Vec<Rule>> {
        let settings = self.local_settings()?;
        let rules = settings["permissions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Some(Rule::all(&rules).unwrap_or_default())
    }

    /// The rules a conversation runs with for `approval`: made with Settings › Permissions as they
    /// are (or, where they aren't its own, the Don't Allows it has), its own folders kept, and the
    /// Don't Allows it brought from its lead's computer (`held`) last.
    pub fn rules(&self, approval: Approval, current: &[Rule], held: &[Rule]) -> Vec<Rule> {
        let made = self.made(approval, current);
        let more: Vec<Rule> = held
            .iter()
            .filter(|rule| rule.holds_back() && !made.contains(rule))
            .cloned()
            .collect();
        made.into_iter().chain(more).collect()
    }

    fn made(&self, approval: Approval, current: &[Rule]) -> Vec<Rule> {
        let settings = self.permissions_here().unwrap_or_else(|| {
            current
                .iter()
                .filter(|rule| rule.holds_back())
                .cloned()
                .collect()
        });
        let start: Vec<Rule> = approval
            .asks_before_commands()
            .then(|| Rule::new("shell", "*", "ask"))
            .into_iter()
            .chain(current.iter().filter(|rule| rule.action == "external_directory" && rule.effect == "allow" && rule.resource != "*").cloned())
            .collect();
        let mut made = refreshed_rules(&start, &settings);
        if approval == Approval::AcceptEdits {
            for rule in &mut made {
                if EDITS.contains(&rule.action.as_str())
                    && rule.resource == "*"
                    && rule.effect == "ask"
                {
                    rule.effect = "allow".into();
                }
            }
        }
        if approval == Approval::Auto
            && settings
                .iter()
                .rev()
                .find(|rule| rule.is_outside())
                .is_some_and(|rule| rule.effect == "ask")
        {
            for rule in &mut made {
                if rule.is_outside() && rule.effect == "allow" {
                    rule.effect = "ask".into();
                }
            }
        }
        if approval == Approval::FullAccess {
            made.insert(0, Rule::new("external_directory", "*", "allow"));
        }
        if matches!(approval, Approval::Auto | Approval::FullAccess) {
            made.splice(0..0, never_held());
        }
        made
    }

    /// A bot's conversation's approval (`approvalOf` for a bot).
    pub fn of_bot(&self, rules: &[Rule], metadata: Option<&Value>) -> Kept {
        let session = json!({ "permissions": rules, "metadata": metadata });
        self.of(&session, true, self.since_for_read(), self.default_approval())
    }

    /// A conversation's approval (`approvalOf`): the one kept with it while its rules are still
    /// those the box made for it; one a client made with an approval alone is that, `pending`
    /// until its rules are made; else as its rules say. Asking before commands is Ask First; for
    /// one from before this box kept approvals (`since`), nothing asking is Full Access, as it ran;
    /// for one a client made since with nothing held back as a whole, this computer's default
    /// (`by_default`), `pending` too. A bot's, unkept, gets the default; one the box made itself,
    /// a subagent's or one with other rules, Auto (a subagent's, Ask First).
    pub fn of(&self, session: &Value, bot: bool, since: f64, by_default: Approval) -> Kept {
        let rules: Vec<Rule> = session["permissions"]
            .as_array()
            .map(|rules| rules.iter().filter_map(Rule::of).collect())
            .unwrap_or_default();
        let own = session["metadata"].get("kuvo");
        let kept = own.and_then(|own| own.get("approval"));
        let applied = own.and_then(|own| own.get("applied"));
        if let (Some(kept), Some(applied)) =
            (kept.and_then(Approval::of), applied.and_then(Approval::of))
            && made_for(&rules, applied)
        {
            let (effective, held) = self.effective(kept);
            return Kept {
                approval: kept,
                stored: true,
                applied: Some(applied),
                effective,
                held,
                pending: false,
            };
        }
        let asked = kept.and_then(Approval::of).filter(|_| applied.is_none());
        let parent = session["parentID"]
            .as_str()
            .is_some_and(|parent| !parent.is_empty());
        let box_made = own.and_then(Value::as_object).is_some_and(|marks| {
            ["bot", "by", "startedBy", "engineFor", "reviewPart", kuvo_engine::old_seat::NOTE]
                .iter()
                .any(|mark| marks.contains_key(*mark))
        });
        let before = session["time"]["created"]
            .as_f64()
            .is_some_and(|created| created < since);
        let whole = rules.iter().any(|rule| {
            rule.resource == "*"
                && rule.effect != "allow"
                && matches!(rule.action.as_str(), "shell" | "edit" | "*")
        });
        let fresh = kept.is_none() && !box_made && !parent && !before && !whole;
        let guessed = asked.unwrap_or(if asks_for(&rules, "shell") {
            Approval::AskFirst
        } else if bot {
            by_default
        } else if parent {
            Approval::AskFirst
        } else if fresh {
            by_default
        } else if before && !box_made {
            Approval::FullAccess
        } else {
            Approval::Auto
        });
        let pending = (asked.is_some() || fresh) && !parent && !bot;
        // (One from before runs as it ran, whatever's switched on here now.)
        if !bot && !pending && before && !box_made && guessed != Approval::Auto {
            return Kept {
                approval: guessed,
                stored: false,
                applied: None,
                effective: guessed,
                held: None,
                pending,
            };
        }
        let (effective, held) = self.effective(guessed);
        Kept {
            approval: guessed,
            stored: false,
            applied: None,
            effective,
            held,
            pending,
        }
    }

    /// Whether rules made for `applied` lack what Auto and Full Access never hold, or keep the asks
    /// a box before put in a bot's: then they're made again.
    pub fn made_before(&self, rules: &[Rule], applied: Approval) -> bool {
        has_former_asks(rules, &self.permissions_here().unwrap_or_default())
            || (matches!(applied, Approval::Auto | Approval::FullAccess)
                && !never_held().iter().all(|rule| rules.contains(rule)))
    }
}

/// Whether rules are still the ones the box made for `applied`.
fn made_for(rules: &[Rule], applied: Approval) -> bool {
    applied.asks_before_commands() == asks_for(rules, "shell")
        && !(applied == Approval::AcceptEdits && asks_for(rules, "edit"))
}

mod former;
mod service;
pub(crate) use former::{has_former_asks, without_former_asks};
pub use service::ApprovalService;

#[cfg(test)]
mod tests;
