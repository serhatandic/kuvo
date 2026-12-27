//! The rules a conversation goes by: its approval's, its own folders', and yours (Settings ›
//! Permissions). They're kept with it, made again as yours change. What decides an ask makes them
//! from what this computer says at that moment (`Here`, `now`), so nothing is asked, allowed or
//! refused by old ones, or by what another computer allowed.

use std::{collections::HashSet, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::new_sessions::{self, Start};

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
        self.action == "external_directory" && self.effect == "allow" && self.resource != "*" && !crate::agent_rules::is_yours(&self.resource)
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
    // A watch asks about its actual shell command when created.
];
/// COMPAT(2027-03-11): What it asked about besides in rules an earlier version made.
/// Goes when supported upgrades no longer bring conversations of 0.7.
const ASKED_FIRST: &[&str] = &["kuvo_watch_for_change"];
const EDITS: &[&str] = &["edit", "write", "patch"];

/// What Auto and Full Access never hold the agent for: reading a `.env` and carrying on after the
/// same call again and again.
pub fn never_held() -> [Rule; 3] {
    [
        Rule::new("read", "*.env", "allow"),
        Rule::new("read", "*.env.*", "allow"),
        Rule::new("doom_loop", "*", "allow"),
    ]
}

pub fn asks_for(rules: &[Rule], action: &str) -> bool {
    rules
        .iter()
        .any(|rule| rule.action == action && rule.resource == "*" && rule.effect == "ask")
}

/// A conversation's rules made again from its approval (it asks first where it asks before
/// commands), with its own folders, and your own rules in Settings › Permissions (`settings`) as
/// they are now, which hold in every mode.
pub fn refreshed_rules(current: &[Rule], settings: &[Rule]) -> Vec<Rule> {
    let person = kuvo_os::platform::person_home();
    let held = held(settings, person.as_deref());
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

/// Whether rules are still the ones the box made for `applied`. (Those for Full Access can ask
/// before every command too, where you say so yourself: they're told by what it never holds.)
pub fn made_for(rules: &[Rule], applied: Approval) -> bool {
    match applied {
        Approval::AskFirst => asks_for(rules, "shell"),
        Approval::AcceptEdits => asks_for(rules, "shell") && !asks_for(rules, "edit"),
        Approval::Auto | Approval::FullAccess => !asks_for(rules, "shell") || never_held().iter().all(|rule| rules.contains(rule)),
    }
}

/// The rules a conversation runs with for `approval`: made with your `settings` (or, where they
/// can't be read or aren't this computer's own, what it has that holds back), its own folders kept, and the Don't Allows
/// it brought from its lead's computer (`held`) last.
pub fn rules(approval: Approval, current: &[Rule], held: &[Rule], settings: Option<&[Rule]>) -> Vec<Rule> {
    with_own(made(approval, current, settings), held)
}

/// `made` with what a conversation holds back of its `own`. The last rule for a thing counts, so what
/// it asks about comes after what's allowed, and what's never allowed stays last.
fn with_own(mut made: Vec<Rule>, own: &[Rule]) -> Vec<Rule> {
    let own = own.iter().filter(|rule| rule.effect != "allow" && !made.contains(rule)).cloned();
    let (never, asks): (Vec<Rule>, Vec<Rule>) = own.partition(Rule::holds_back);
    if !asks.is_empty() {
        let (yours, rest): (Vec<Rule>, Vec<Rule>) = made.into_iter().partition(Rule::holds_back);
        made = rest.into_iter().chain(asks).chain(yours).collect();
    }
    made.extend(never);
    made
}

/// What `session` (as it's kept) holds back that isn't your settings': what it brought from its lead's
/// computer that's never allowed, and what else it had when its rules were made (`all_own`).
pub fn brought(session: &Value) -> Vec<Rule> {
    let held = session["metadata"]["kuvo"]["held"].as_array();
    held.into_iter().flatten().filter_map(Rule::of).filter(|rule| rule.effect != "allow").collect()
}

/// All that `session` (as it's kept) holds back of its own, whatever your `settings` say, to be kept
/// with it (`held`) as its rules are made: what's never allowed (`own`), and what it asks about that
/// no mode does. (Not what an earlier version had it ask by itself.)
pub fn all_own(session: &Value, settings: &[Rule]) -> Vec<Rule> {
    let kept = kept(session);
    if made_by_box(session, &kept).is_some() {
        return brought(session);
    }
    let yours = held(settings, kuvo_os::platform::person_home().as_deref());
    let mut own = brought(session);
    for rule in without_former_asks(&held_back(&kept), settings) {
        if !yours.contains(&rule) && !own.contains(&rule) {
            own.push(rule);
        }
    }
    own
}

/// What's never allowed in `session` (as it's kept) of its own, whatever your `settings` say: what it
/// brought, and, where its approval isn't kept, what else it has.
pub fn own(session: &Value, settings: &[Rule]) -> Vec<Rule> {
    let yours = held(settings, kuvo_os::platform::person_home().as_deref());
    let mut own: Vec<Rule> = brought(session).into_iter().filter(Rule::holds_back).collect();
    // (Whatever its mode: what's never allowed is the same in each.)
    let rules = if made_by_box(session, &kept(session)).is_some() { Vec::new() } else { kept(session) };
    for rule in rules {
        if rule.holds_back() && !yours.contains(&rule) && !own.contains(&rule) {
            own.push(rule);
        }
    }
    own
}

pub use kuvo_protocol::settings_pages::permissions::is_readable;

/// Your rules as they're kept, each read by itself. What one that can't be read may be for, by what
/// it does say, is asked about, and no rule of yours is an exception to that.
pub fn read(kept: &[Value]) -> Vec<Rule> {
    let (readable, odd): (Vec<&Value>, Vec<&Value>) = kept.iter().partition(|rule| is_readable(rule));
    let mut rules: Vec<Rule> = readable.into_iter().filter_map(Rule::of).collect();
    if odd.is_empty() {
        return rules;
    }
    let person = kuvo_os::platform::person_home();
    for rule in odd {
        let of = |name: &str| rule[name].as_str().filter(|said| !said.is_empty()).unwrap_or("*");
        let ask = Rule::new(of("action"), of("resource"), "ask");
        rules.retain(|rule| rule.effect != "allow" || !crate::agent_rules::is_exception((&rule.action, &rule.resource), (&ask.action, &ask.resource), person.as_deref()));
        rules.push(ask);
    }
    rules
}

/// What a conversation's rules hold back of their own: all that asks, but what its approval asks about.
/// (No approval asks before every read, or before everything: such a rule was said by someone.)
pub fn held_back(rules: &[Rule]) -> Vec<Rule> {
    let by_approval = |rule: &Rule| rule.resource == "*" && ASK_FIRST.iter().chain(ASKED_FIRST).any(|action| *action == rule.action);
    rules.iter().filter(|rule| rule.holds_back() || rule.effect == "ask" && !by_approval(rule)).cloned().collect()
}

/// Your rules on this computer, or none where not one can be read or they aren't its own yet (a
/// machine's are once their file is there): a conversation then goes by those it has.
pub fn yours(home: &Path, mac: bool) -> Option<Vec<Rule>> {
    let settings = crate::settings::load(home, mac).ok()?;
    from_settings(settings.as_ref(), mac)
}

/// The same decision from the settings already read for Blocks.
pub fn from_settings(settings: Option<&serde_json::Map<String, Value>>, mac: bool) -> Option<Vec<Rule>> {
    if settings.is_none() && !mac {
        return None;
    }
    let rules = settings.and_then(|settings| settings.get("permissions")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    (rules.is_empty() || rules.iter().any(is_readable)).then(|| read(rules))
}

/// What this computer has a say in for every conversation on it, as it's set now. Whoever decides
/// for one needs it, so none goes by what the conversation says alone.
#[derive(Clone, Debug)]
pub struct Here {
    /// Your rules (`yours`).
    settings: Option<Vec<Rule>>,
    /// Whether you confirmed Full Access here; none where you never said.
    full_access: Option<bool>,
    /// How a new conversation starts here.
    start: Approval,
    /// When this computer first kept approvals (ms); none: not known.
    since: Option<f64>,
    /// Those that came from another computer, once one asks; none where that can't be read.
    came: std::sync::OnceLock<Option<HashSet<String>>>,
    home: PathBuf,
}

/// COMPAT(2027-03-11): Whether a conversation without an approval is from before this computer had any.
/// Goes when supported upgrades and restores no longer bring conversations of 0.7.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Before {
    /// Made here before that: it goes on as it ran.
    Here,
    /// Made since, or another computer's: it starts as a new one here.
    No,
    /// Not to be told now: it asks first, and nothing is kept with it.
    Unknown,
}

impl Here {
    /// As `home` has it. Where its approvals can't be read, nothing is confirmed.
    pub fn read(home: &Path, mac: bool) -> Self {
        Self::with(home, yours(home, mac))
    }

    /// The same, with your rules already read (`from_settings`).
    pub fn with(home: &Path, settings: Option<Vec<Rule>>) -> Self {
        let kept = match new_sessions::read_approvals(home) {
            Ok(kept) => kept,
            Err(error) => {
                eprintln!("Kuvo could not read approvals: {error}");
                return Self { settings, full_access: Some(false), start: Approval::AskFirst, since: None, came: Default::default(), home: home.to_owned() };
            }
        };
        let mut here = Self {
            settings,
            full_access: kept.get("fullAccess").filter(|said| !said.is_null()).map(|said| *said == Value::Bool(true)),
            start: Approval::AskFirst,
            since: kept.get("since").and_then(Value::as_f64),
            came: Default::default(),
            home: home.to_owned(),
        };
        here.start = here.allows(Approval::of(&json!(Start::of(&kept).here())).unwrap_or(Approval::AskFirst));
        here
    }

    /// The approval a new conversation here gets where nothing says, as Settings › Permissions has
    /// it: Ask First until you choose.
    pub fn start(&self) -> Approval {
        self.start
    }

    /// `wanted`, or what it comes to here: Full Access that isn't confirmed on this computer asks
    /// first, and so does Auto, which needs a sandbox no computer has yet.
    pub fn allows(&self, wanted: Approval) -> Approval {
        match wanted {
            Approval::FullAccess if self.full_access == Some(true) => wanted,
            Approval::Auto | Approval::FullAccess => Approval::AskFirst,
            wanted => wanted,
        }
    }

    /// Told by when it was made and by this computer's moves, not by a note of its own: one would go
    /// along to every copy of it.
    fn before(&self, session: &Value) -> Before {
        let Some(since) = self.since else { return Before::Unknown };
        if session["time"]["created"].as_f64().is_none_or(|created| created >= since) {
            return Before::No;
        }
        let came = self.came.get_or_init(|| match came_from_elsewhere(&self.home) {
            Ok(came) => Some(came),
            Err(error) => {
                eprintln!("Kuvo could not read which conversations came from another computer: {error}");
                None
            }
        });
        match (came, session["id"].as_str()) {
            (Some(came), Some(id)) if came.contains(id) => Before::No,
            (Some(_), Some(_)) => Before::Here,
            _ => Before::Unknown,
        }
    }
}

/// COMPAT(2027-03-11): The conversations that came to `home` from another computer, as its moves say (a row each,
/// for good). One that comes to this version has its approval from then on (`arrive`).
/// Goes with `Before`.
fn came_from_elsewhere(home: &Path) -> std::io::Result<HashSet<String>> {
    let Some(kept) = crate::files::read(&home.join("run/moves/moved.json"))? else { return Ok(HashSet::new()) };
    let rows: Vec<Value> = serde_json::from_slice(&kept)?;
    let came = rows.iter().filter(|row| row["arrived"] == Value::Bool(true));
    Ok(came.filter_map(|row| row["session"].as_str()).map(str::to_owned).collect())
}

fn kept(session: &Value) -> Vec<Rule> {
    session["permissions"].as_array().into_iter().flatten().filter_map(Rule::of).collect()
}

/// What the box made these rules of `session` for (`applied`), with the approval it's kept with;
/// none: they aren't the box's.
fn made_by_box(session: &Value, kept: &[Rule]) -> Option<Approval> {
    let marks = &session["metadata"]["kuvo"];
    Approval::of(&marks["approval"])?;
    Approval::of(&marks["applied"]).filter(|applied| made_for(kept, *applied))
}

/// Whether nobody ever kept an approval with `session`.
fn has_no_approval(session: &Value) -> bool {
    session["metadata"]["kuvo"]["approval"].is_null()
}

fn is_subagent(session: &Value) -> bool {
    session["parentID"].as_str().is_some_and(|parent| !parent.is_empty())
}

/// Notes the box writes on a conversation it made for a bot or an agent. One of those without an
/// approval asks first, except a bot's own.
const BOX_MADE: [&str; 5] = ["startedBy", "engineFor", "reviewPart", "seat", "skillDraft"];

fn is_box_made(session: &Value) -> bool {
    let marks = &session["metadata"]["kuvo"];
    let a_bots = marks["by"]["bot"].is_string() && marks["by"]["name"].is_string();
    !a_bots && (BOX_MADE.iter().any(|mark| !marks[*mark].is_null()) || !marks["by"].is_null())
}

/// What a conversation is set to, and what it comes to on this computer now. Everything goes by
/// this one: its turns, what's shown, the browser, the Vault, its watches and what it starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mode {
    /// What it's set to; where nobody said, what it starts with, or what its rules say.
    pub set: Approval,
    /// What it goes by: never more than this computer allows, nor than its rules are made for.
    pub now: Approval,
    /// What the box made its rules for; none: they aren't the box's, and Full Access is then one
    /// nobody chose (`Before::Here`), or that a client alone says.
    pub applied: Option<Approval>,
    /// One a client made that waits for the box to keep its approval and make its rules.
    pub pending: bool,
}

impl Mode {
    /// Whether it's one from before there were approvals here that goes on as it ran (`Before::Here`),
    /// a bot's too: nothing is kept with it.
    pub fn is_as_before(&self) -> bool {
        self.set == Approval::FullAccess && self.applied.is_none() && !self.pending
    }
}

/// The mode of `session` (as it's kept) here now.
pub fn mode(session: &Value, here: &Here) -> Mode {
    let kept = kept(session);
    let marks = &session["metadata"]["kuvo"];
    let own = Approval::of(&marks["approval"]);
    if let (Some(set), Some(applied)) = (own, made_by_box(session, &kept)) {
        return Mode { set, now: here.allows(set.min(applied)), applied: Some(applied), pending: false };
    }
    let asks = asks_for(&kept, "shell");
    let holds = kept.iter().any(|rule| rule.resource == "*" && rule.effect != "allow" && matches!(rule.action.as_str(), "shell" | "edit" | "*"));
    let (set, pending) = match own {
        // (Said by a client alone.)
        Some(own) if marks["applied"].is_null() => (own, true),
        None if has_no_approval(session) && !holds && !is_subagent(session) && !is_box_made(session) => match here.before(session) {
            // (Nobody chose it, so what's never been said here doesn't stop it. Once you say no, it does.)
            Before::Here => {
                let now = if here.full_access == Some(false) { Approval::AskFirst } else { Approval::FullAccess };
                return Mode { set: Approval::FullAccess, now, applied: None, pending: false };
            }
            Before::Unknown => (Approval::AskFirst, false),
            _ => (here.start, true),
        },
        // Its rules aren't those made for it, or it's a mode this box doesn't know.
        _ => (Approval::AskFirst, false),
    };
    let now = here.allows(set);
    Mode { set, now: if asks { now.min(Approval::AskFirst) } else { now }, applied: None, pending: pending && !is_subagent(session) }
}

/// The rules `session` (as it's kept) goes by now, on this computer as it's set.
pub fn now(session: &Value, here: &Here) -> Vec<Rule> {
    let kept = kept(session);
    let settings = here.settings.as_deref();
    let mode = mode(session, here);
    // Rules that aren't the box's are never made to allow more than they do.
    if mode.applied.is_none() && (mode.now == Approval::FullAccess || asks_for(&kept, "shell")) {
        return match settings {
            Some(settings) => holding(kept, settings),
            None => kept,
        };
    }
    if settings.is_none() && mode.applied == Some(mode.now) {
        return kept;
    }
    let rules = rules(mode.now, &kept, &brought(session), settings);
    if mode.applied.is_none() { with_own(rules, &held_back(&kept)) } else { rules }
}

/// `session` (its header) came from another computer: its rules are made for what its mode comes
/// to here before anything of it can run. What the person set it to stays, for a computer that
/// allows it. One that had no approval of its own starts as a new one here does, however old it is.
pub fn arrive(session: &mut Map<String, Value>, here: &Here) {
    let came = Value::Object(session.clone());
    let marks = &came["metadata"]["kuvo"];
    // (A subagent's goes by the conversation that started it, which comes with it.)
    if has_no_approval(&came) && is_subagent(&came) {
        return;
    }
    let kept = kept(&came);
    let set = Approval::of(&marks["approval"]);
    // (A mode this box doesn't know asks first here, and stays what it's set to.)
    let unknown = set.is_none() && !has_no_approval(&came);
    let wanted = set.unwrap_or(if unknown || asks_for(&kept, "shell") { Approval::AskFirst } else { here.start });
    let applied = here.allows(wanted);
    let settings = here.settings.as_deref();
    let held = all_own(&came, settings.unwrap_or_default());
    session.insert("permissions".into(), json!(rules(applied, &kept, &held, settings)));
    let metadata = object(session.entry("metadata").or_insert_with(|| json!({})));
    let marks = object(metadata.entry("kuvo").or_insert_with(|| json!({})));
    if !unknown {
        marks.insert("approval".into(), json!(wanted));
    }
    marks.insert("applied".into(), json!(applied));
    if !held.is_empty() {
        marks.insert("held".into(), json!(held));
    }
}

fn object(value: &mut Value) -> &mut Map<String, Value> {
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut().expect("an object")
}

/// What you said yourself of those: your rules, and what's never allowed that it has besides. What
/// its approval asks about on its own isn't among them.
pub fn said(session: &Value, here: &Here) -> Vec<Rule> {
    let settings = here.settings.as_deref();
    let marks = &session["metadata"]["kuvo"];
    let kept = kept(session);
    let own = match settings {
        Some(_) if !marks["approval"].is_null() => brought(session),
        Some(_) => kept.into_iter().filter(Rule::holds_back).collect(),
        None => held_back(&kept),
    };
    let mut said = held(settings.unwrap_or_default(), kuvo_os::platform::person_home().as_deref());
    let more: Vec<Rule> = own.into_iter().filter(|rule| !said.contains(rule)).collect();
    said.extend(more);
    said
}

/// One whose approval isn't kept: what you hold back holds there too, and what's allowed is what it
/// has. What's never allowed stays last.
fn holding(mut kept: Vec<Rule>, settings: &[Rule]) -> Vec<Rule> {
    let person = kuvo_os::platform::person_home();
    let yours = held(settings, person.as_deref());
    if yours.iter().all(|rule| rule.effect == "allow" || kept.contains(rule)) {
        return kept;
    }
    let more: Vec<Rule> = yours.into_iter().filter(|rule| rule.effect != "allow" || kept.contains(rule)).collect();
    let never: Vec<Rule> = kept.iter().filter(|rule| rule.holds_back()).cloned().collect();
    kept.extend(more.into_iter().chain(never));
    kept
}

fn held(settings: &[Rule], person: Option<&Path>) -> Vec<Rule> {
    crate::agent_rules::held(settings.iter().map(|rule| (rule.action.as_str(), rule.resource.as_str(), rule.effect.as_str())), person)
        .into_iter().map(|rule| Rule { action: rule.action, resource: rule.resource, effect: rule.effect }).collect()
}

fn made(approval: Approval, current: &[Rule], settings: Option<&[Rule]>) -> Vec<Rule> {
    let settings = settings.map_or_else(|| held_back(current), <[Rule]>::to_vec);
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

mod former;
pub use former::{has_former_asks, without_former_asks};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shell(line: &str, effect: &str) -> Rule {
        Rule::new("shell", line, effect)
    }

    fn here(settings: Option<&[Rule]>, full_access: bool) -> Here {
        Here {
            settings: settings.map(<[Rule]>::to_vec), full_access: Some(full_access), start: Approval::AskFirst, since: Some(100.0),
            came: Some(HashSet::from(["ses_came".to_owned()])).into(), home: PathBuf::new(),
        }
    }

    fn says<'a>(rules: &'a [Rule], line: &str) -> Option<&'a str> {
        rules.iter().rev().find(|rule| rule.action == "shell" && crate::skills::matches_glob(&rule.resource, line)).map(|rule| rule.effect.as_str())
    }

    #[test]
    fn a_session_goes_by_your_rules_as_they_are_now() {
        let before = [shell("git *", "allow"), shell("rm *", "deny")];
        let kept = rules(Approval::AskFirst, &[], &[], Some(&before));
        let session = json!({"permissions": kept, "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst", "held": [shell("scp *", "deny")]}}});
        let after = [shell("git push *", "deny"), shell("npm test", "allow")];
        let now = now(&session, &here(Some(&after), true));
        assert_eq!(["git push", "npm test", "git log", "rm a", "scp a"].map(|line| says(&now, line)), [Some("deny"), Some("allow"), Some("ask"), Some("ask"), Some("deny")]);
        // (As it's kept once it's made again.)
        assert_eq!(now, rules(Approval::AskFirst, &kept, &brought(&session), Some(&after)));
        // Where your rules can't be read, it goes by those it has.
        assert_eq!(super::now(&session, &here(None, true)), kept);
    }

    #[test]
    fn what_you_said_is_told_from_what_its_approval_asks() {
        let yours = [shell("git push *", "ask"), shell("rm *", "deny")];
        let session = json!({"permissions": rules(Approval::AskFirst, &[], &[], Some(&yours)), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst", "held": [shell("scp *", "deny")]}}});
        let told = said(&session, &here(Some(&yours), true));
        assert_eq!(["ls", "git push", "rm a", "scp a"].map(|line| says(&told, line)), [None, Some("ask"), Some("deny"), Some("deny")]);
        assert!(said(&json!({"permissions": rules(Approval::AskFirst, &[], &[], Some(&[])), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst"}}}), &here(Some(&[]), true)).is_empty());
        // One without an approval of its own has what it never allows besides.
        assert_eq!(says(&said(&json!({"permissions": [shell("*", "ask"), shell("dd *", "deny")]}), &here(Some(&yours), true)), "dd a"), Some("deny"));
    }

    #[test]
    fn one_without_an_approval_of_its_own_is_allowed_no_more_by_them() {
        let kept = [shell("*", "ask"), shell("git *", "allow"), shell("rm *", "deny")];
        let session = json!({"permissions": kept});
        assert_eq!(now(&session, &here(Some(&[shell("git *", "allow"), shell("rm *", "deny")]), true)), kept);
        let now = now(&session, &here(Some(&[shell("rm *", "allow"), shell("npm *", "allow"), shell("git push *", "deny")]), true));
        assert_eq!(["git push", "git log", "rm a", "npm test"].map(|line| says(&now, line)), [Some("deny"), Some("allow"), Some("deny"), Some("ask")]);
    }

    #[test]
    fn what_a_session_never_allows_of_its_own_is_told_from_yours() {
        let (push, rm, scp) = (shell("git push *", "deny"), shell("rm *", "deny"), shell("scp *", "deny"));
        let yours = std::slice::from_ref(&push);
        let without = json!({"permissions": [shell("*", "ask"), rm, push]});
        assert_eq!(own(&without, yours), [rm.clone()]);
        // (What an approval's rules have besides is one of yours from before.)
        let with = json!({"permissions": rules(Approval::AskFirst, &[], &[scp.clone()], Some(&[push.clone(), rm])), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst", "held": [scp]}}});
        assert_eq!(own(&with, yours), [scp.clone()]);
    }

    // By hand, or by a newer Kuvo: one that can't be read takes none of the others with it.
    #[test]
    fn each_of_your_rules_is_read_by_itself_and_one_that_cant_be_holds_back_what_it_names() {
        let home = tempfile::tempdir().unwrap();
        let yours = |rules: Value| {
            crate::settings::save(home.path(), json!({"permissions": rules}).as_object().unwrap()).unwrap();
            super::yours(home.path(), true)
        };
        let now = |rules: Value| rules_of(&yours(rules).expect("some can be read"));
        fn rules_of(settings: &[Rule]) -> Vec<Rule> {
            rules(Approval::FullAccess, &[], &[], Some(settings))
        }
        let good = [shell("git push *", "deny"), shell("npm *", "allow"), shell("make *", "allow"), shell("rm *", "ask")];
        let lines = ["git push", "npm test", "make all", "rm a", "ls"];
        for odd in [json!({"action": "shell", "resource": "npm publish *", "effect": ""}), json!({"action": "shell", "resource": "npm publish *"}), json!({"action": "shell", "resource": "npm publish *", "effect": 4}), json!({"resource": "npm publish *", "effect": "deny"})] {
            let rules = now(json!([good[0], odd, good[1], good[2], good[3]]));
            assert_eq!(lines.map(|line| says(&rules, line)), [Some("deny"), Some("allow"), Some("allow"), Some("ask"), None], "{odd}");
            assert_eq!(says(&rules, "npm publish now"), Some("ask"), "{odd}");
        }
        // One that doesn't say which is for all of them.
        for odd in [json!({"action": "shell", "effect": "deny"}), json!({"action": "shell", "resource": "", "effect": "deny"}), json!({"action": "shell", "resource": ["npm", "make"], "effect": "deny"})] {
            assert_eq!(lines.map(|line| says(&now(json!([good[0], good[1], odd])), line).map(str::to_owned)), [Some("deny"), Some("ask"), Some("ask"), Some("ask"), Some("ask")].map(|effect| effect.map(str::to_owned)), "{odd}");
        }
        let rules = now(json!([good[0], good[1], "words"]));
        assert!(rules.iter().any(|rule| rule.action == "*" && rule.resource == crate::agent_rules::EVERYTHING && rule.effect == "ask"), "{rules:?}");
        assert!(!rules.contains(&good[1]));
        // Where none can be read, a session goes by those it has; and no rules are no rules.
        assert_eq!(yours(json!([{"action": "shell"}, null])), None);
        assert_eq!(yours(json!([])), Some(Vec::new()));
    }

    #[test]
    fn a_session_whose_approval_changes_while_yours_cant_be_read_keeps_what_you_hold_back() {
        let kept = rules(Approval::AskFirst, &[], &[], Some(&[shell("rm *", "ask"), shell("git push *", "deny"), shell("npm *", "allow")]));
        let free = rules(Approval::FullAccess, &kept, &[], None);
        assert_eq!(["rm a", "git push", "npm test", "ls"].map(|line| says(&free, line)), [Some("ask"), Some("deny"), None, None]);
    }

    #[test]
    fn thousands_of_your_rules_are_made_anew_for_each_ask_in_no_time() {
        let many: Vec<Rule> = (0..2000).map(|at| shell(&format!("npm run part-{at} *"), "allow")).chain([shell("npm publish *", "ask"), shell("git push *", "ask")]).collect();
        let session = json!({"permissions": rules(Approval::AskFirst, &[], &[], Some(&many)), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst"}}});
        let from = std::time::Instant::now();
        assert!(now(&session, &here(Some(&many), true)).len() > 2000);
        println!("2,000 rules made anew in {:?}", from.elapsed());
    }

    fn set_to(approval: &str, applied: &str, permissions: &[Rule]) -> Value {
        json!({"time": {"created": 1}, "permissions": permissions, "metadata": {"kuvo": {"approval": approval, "applied": applied}}})
    }

    /// A conversation can ask before something no mode asks about, such as reading any file.
    #[test]
    fn what_a_session_asks_about_of_its_own_is_still_asked_about() {
        for own in [Rule::new("read", "*", "ask"), Rule::new("*", "*", "ask")] {
            for settings in [None, Some(&[][..])] {
                let here = here(settings, false);
                let session = json!({"id": "ses_a", "time": {"created": 1}, "permissions": [own]});
                assert!(now(&session, &here).contains(&own), "{own:?}, {settings:?}");
                // Your own rules can't be read, and its mode counts for less here: they're what it was made with.
                let made = rules(Approval::FullAccess, &[], &[], Some(&[own.clone()]));
                let lowered = now(&set_to("fullAccess", "fullAccess", &made), &here);
                let yours = Rule::new(&own.action, crate::agent_rules::EVERYTHING, "ask");
                assert_eq!(lowered.contains(&yours), settings.is_none(), "{own:?}, {settings:?}");
            }
        }
    }

    #[test]
    fn a_session_goes_by_the_lower_of_its_mode_and_what_this_computer_allows() {
        let yours = [shell("rm *", "deny")];
        let free = rules(Approval::FullAccess, &[], &[], Some(&yours));
        let session = set_to("fullAccess", "fullAccess", &free);
        assert_eq!(now(&session, &here(Some(&yours), true)), free);
        for settings in [Some(&yours[..]), None] {
            let off = here(settings, false);
            assert_eq!(mode(&session, &off).now, Approval::AskFirst);
            let now = now(&session, &off);
            assert_eq!(["ls", "rm a"].map(|line| says(&now, line)), [Some("ask"), Some("deny")]);
            assert!(!now.contains(&Rule::new("external_directory", "*", "allow")));
        }
        // Auto needs what no computer has; and a mode a computer allows is what it was set to.
        assert_eq!(mode(&set_to("auto", "auto", &rules(Approval::Auto, &[], &[], None)), &here(None, true)).now, Approval::AskFirst);
        let edits = rules(Approval::AcceptEdits, &[], &[], None);
        assert_eq!(mode(&set_to("acceptEdits", "acceptEdits", &edits), &here(None, false)).now, Approval::AcceptEdits);
        // One made for less than it was set to goes by that until it's made again.
        assert_eq!(mode(&set_to("fullAccess", "askFirst", &rules(Approval::AskFirst, &[], &[], None)), &here(None, true)).now, Approval::AskFirst);
    }

    #[test]
    fn rules_the_box_didnt_make_never_come_to_more_than_the_mode_shown() {
        let on = here(Some(&[]), true);
        let asks = |session: &Value| says(&now(session, &on), "ls") == Some("ask");
        // Its rules gone, or not made yet: its mode holds.
        assert!(asks(&set_to("askFirst", "askFirst", &[])));
        assert!(asks(&json!({"metadata": {"kuvo": {"approval": "askFirst"}}})));
        assert!(!asks(&json!({"metadata": {"kuvo": {"approval": "fullAccess"}}})));
        // One nobody set starts as a new one here, however old it is.
        assert!(asks(&json!({"time": {"created": 200}})));
        assert!(asks(&json!({"time": {"created": 1}})));
        // What it holds back of its own stays.
        let own = json!({"time": {"created": 200}, "permissions": [shell("*", "allow"), shell("dd *", "deny")]});
        assert_eq!(["ls", "dd a"].map(|line| says(&now(&own, &on), line).map(str::to_owned)), [Some("ask".into()), Some("deny".into())]);
    }

    #[test]
    fn one_from_another_computer_has_its_mode_here_as_it_arrives() {
        let arrives = |session: Value, here: &Here| {
            let mut session = session.as_object().unwrap().clone();
            arrive(&mut session, here);
            Value::Object(session)
        };
        let marks = |session: &Value| (session["metadata"]["kuvo"]["approval"].clone(), session["metadata"]["kuvo"]["applied"].clone());
        let free = rules(Approval::FullAccess, &[], &[], Some(&[]));
        let (on, off) = (here(Some(&[]), true), here(Some(&[]), false));
        let full = arrives(set_to("fullAccess", "fullAccess", &free), &off);
        assert_eq!(marks(&full), (json!("fullAccess"), json!("askFirst")));
        assert!(asks_for(&kept(&full), "shell"));
        assert_eq!(marks(&arrives(full, &on)), (json!("fullAccess"), json!("fullAccess")));
        // However old it is, one nobody set isn't from before approvals here.
        let old = arrives(json!({"time": {"created": 1}, "permissions": [Rule::new("*", "*", "allow"), shell("dd *", "deny")]}), &on);
        assert_eq!(marks(&old), (json!("askFirst"), json!("askFirst")));
        assert_eq!(["ls", "dd a"].map(|line| says(&now(&old, &on), line).map(str::to_owned)), [Some("ask".into()), Some("deny".into())]);
        // What the person chose stays, whatever its rules are, and here it goes by what this computer allows.
        for rules in [&[][..], &[shell("*", "ask")]] {
            assert_eq!(marks(&arrives(set_to("fullAccess", "fullAccess", rules), &off)), (json!("fullAccess"), json!("askFirst")));
            assert_eq!(marks(&arrives(set_to("fullAccess", "fullAccess", rules), &on)), (json!("fullAccess"), json!("fullAccess")));
        }
        // A mode this box doesn't know asks first here, and is still the one it's set to.
        let newer = arrives(set_to("another", "another", &[]), &on);
        assert_eq!(marks(&newer), (json!("another"), json!("askFirst")));
        assert_eq!(mode(&newer, &on), Mode { set: Approval::AskFirst, now: Approval::AskFirst, applied: None, pending: false });
        // A subagent's goes by the conversation that came with it.
        let child = json!({"parentID": "ses_lead", "metadata": {"kuvoSubagent": true}});
        assert_eq!(arrives(child.clone(), &off), child);
    }

    /// What it asks about of its own, and what it never allows, are still there on another computer and
    /// once a mode is chosen, over what you allow, and under what you never do.
    #[test]
    fn a_sessions_own_rules_stay_as_its_rules_are_made() {
        let yours = [Rule::new("read", "/work/**", "allow"), Rule::new("read", "/keys/**", "deny")];
        let own = [Rule::new("read", "*", "ask"), shell("dd *", "deny")];
        let old = shell("sudo *", "ask");
        let asks = |rules: &[Rule], action: &str, name: &str| {
            rules.iter().rev().find(|rule| rule.action == action && crate::skills::matches_glob(&rule.resource, name)).map(|rule| rule.effect.clone())
        };
        for settings in [Some(&yours[..]), None] {
            let here = here(settings, true);
            let mut session = json!({"id": "ses_a", "time": {"created": 1}, "permissions": [own[0], own[1], old], "metadata": {"kuvo": {"approval": "fullAccess"}}}).as_object().unwrap().clone();
            let mut before = None;
            // (Again on the next computer, where nothing is added any more.)
            for _ in 0..3 {
                arrive(&mut session, &here);
                let kept = kept(&Value::Object(session.clone()));
                assert_eq!(brought(&Value::Object(session.clone())), own);
                assert_eq!(asks(&kept, "read", "/work/a").as_deref(), Some("ask"), "{kept:?}");
                assert_eq!(asks(&kept, "shell", "dd a").as_deref(), Some("deny"), "{kept:?}");
                if settings.is_some() {
                    assert_eq!(asks(&kept, "read", "/keys/a").as_deref(), Some("deny"), "{kept:?}");
                    assert_eq!(asks(&kept, "shell", "sudo ls"), None, "an earlier version's own");
                    assert_eq!(before.replace(kept.clone()).unwrap_or(kept.clone()), kept);
                }
            }
        }
    }

    // Also as an earlier version kept one that names no command: spelled as the mode's own.
    #[test]
    fn full_access_with_a_rule_of_yours_that_asks_about_everything_is_still_full_access() {
        for everything in ["*", crate::agent_rules::EVERYTHING] {
            let mut made = rules(Approval::FullAccess, &[], &[], Some(&[]));
            made.push(shell(everything, "ask"));
            let session = set_to("fullAccess", "fullAccess", &made);
            let yours = [shell("*", "ask")];
            let on = here(Some(&yours), true);
            assert_eq!(mode(&session, &on), Mode { set: Approval::FullAccess, now: Approval::FullAccess, applied: Some(Approval::FullAccess), pending: false }, "{everything}");
            assert_eq!(says(&now(&session, &on), "ls"), Some("ask"), "{everything}: your rule holds");
            // On a computer that doesn't have the rule, nothing is left of it.
            let mut moved = session.as_object().unwrap().clone();
            arrive(&mut moved, &here(Some(&[]), true));
            let moved = Value::Object(moved);
            assert_eq!((mode(&moved, &on).set, says(&now(&moved, &here(Some(&[]), true)), "ls")), (Approval::FullAccess, None), "{everything}");
        }
        // Rules made for Ask First aren't taken for it.
        assert_eq!(mode(&set_to("fullAccess", "fullAccess", &rules(Approval::AskFirst, &[], &[], None)), &here(None, true)).now, Approval::AskFirst);
    }

    #[test]
    fn one_from_before_approvals_goes_on_as_it_ran_until_you_say_no() {
        let yours = [shell("rm *", "deny")];
        let (on, off) = (here(Some(&yours), true), here(Some(&yours), false));
        let never_said = Here { full_access: None, ..here(Some(&yours), false) };
        let old = json!({"id": "ses_a", "time": {"created": 1}, "permissions": [shell("dd *", "deny")], "metadata": {"kuvoAgent": "codex"}});
        let runs = |line: &str, here: &Here| says(&now(&old, here), line).map(str::to_owned);
        for here in [&on, &never_said] {
            assert_eq!(mode(&old, here), Mode { set: Approval::FullAccess, now: Approval::FullAccess, applied: None, pending: false });
            assert_eq!(["ls", "dd a", "rm a"].map(|line| runs(line, here)), [None, Some("deny".into()), Some("deny".into())]);
        }
        assert_eq!((says(&said(&old, &on), "dd a"), own(&old, &[])), (Some("deny"), vec![shell("dd *", "deny")]));
        // Full Access turned off here holds for it as for every other.
        assert_eq!(mode(&old, &off), Mode { set: Approval::FullAccess, now: Approval::AskFirst, applied: None, pending: false });
        assert_eq!(["ls", "dd a", "rm a"].map(|line| runs(line, &off)), [Some("ask".into()), Some("deny".into()), Some("deny".into())]);
        // So does what can't be read, and nothing is kept with it meanwhile.
        for unread in [Here { since: None, ..here(Some(&yours), false) }, Here { came: None.into(), ..here(Some(&yours), true) }] {
            assert_eq!(mode(&old, &unread), Mode { set: Approval::AskFirst, now: Approval::AskFirst, applied: None, pending: false });
        }
        // Not one that came from another computer, one made since, one whose rules or maker say it, a
        // subagent, or one that has a mode.
        let but = |more: Value| {
            let mut session = old.clone();
            session.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            session
        };
        for other in [json!({"id": "ses_came"}), json!({"time": {"created": 200}}), json!({"permissions": [shell("*", "ask")]}), json!({"metadata": {"kuvo": {"startedBy": "ses_b"}}}),
            json!({"parentID": "ses_b"}),
            json!({"metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst"}}})] {
            assert_eq!(mode(&but(other.clone()), &on).now, Approval::AskFirst, "{other}");
        }
        // A bot's own, and one a bot started, go on so as well.
        for bots in [json!({"kuvo": {"bot": "bot_a"}}), json!({"kuvo": {"by": {"bot": "bot_a", "name": "Ada"}}})] {
            let bots = but(json!({"metadata": bots}));
            assert!(mode(&bots, &never_said).is_as_before() && mode(&bots, &never_said).now == Approval::FullAccess, "{bots}");
            assert_eq!(mode(&bots, &off).now, Approval::AskFirst);
        }
        // On another computer it starts as a new one does there, and it's that here too once it's back.
        let mut moved = old.as_object().unwrap().clone();
        arrive(&mut moved, &on);
        assert_eq!(mode(&Value::Object(moved), &on), Mode { set: Approval::AskFirst, now: Approval::AskFirst, applied: Some(Approval::AskFirst), pending: false });
    }

    #[test]
    fn what_came_from_another_computer_is_told_by_the_moves() {
        let home = tempfile::tempdir().unwrap();
        new_sessions::change_approvals(home.path(), |kept| kept.insert("since".into(), json!(100))).unwrap();
        let moves = home.path().join("run/moves");
        std::fs::create_dir_all(&moves).unwrap();
        let old = |id: &str| json!({"id": id, "time": {"created": 1}});
        let modes = || ["ses_here", "ses_left", "ses_came"].map(|id| mode(&old(id), &Here::read(home.path(), true)).now);
        assert_eq!(modes(), [Approval::FullAccess; 3], "nothing moved");
        std::fs::write(moves.join("moved.json"), json!([{"session": "ses_came", "key": "k", "at": 1, "arrived": true}, {"session": "ses_left", "key": "k", "at": 1}]).to_string()).unwrap();
        assert_eq!(modes(), [Approval::FullAccess, Approval::FullAccess, Approval::AskFirst]);
        std::fs::write(moves.join("moved.json"), "[").unwrap();
        assert_eq!(modes(), [Approval::AskFirst; 3]);
        std::fs::remove_file(moves.join("moved.json")).unwrap();
        // Approvals that can't be read confirm nothing.
        new_sessions::change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(true))).unwrap();
        assert_eq!(modes(), [Approval::FullAccess; 3]);
        crate::settings_store::change(home.path(), crate::settings_store::APPROVAL, |kept| { kept.insert("fullAccess".into(), json!("yes")); Ok(()) }).unwrap();
        assert_eq!(modes(), [Approval::AskFirst; 3]);
    }

    #[test]
    fn full_access_is_had_only_while_its_confirmed() {
        let home = tempfile::tempdir().unwrap();
        let session = set_to("fullAccess", "fullAccess", &rules(Approval::FullAccess, &[], &[], None));
        new_sessions::change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(true))).unwrap();
        assert_eq!(mode(&session, &Here::read(home.path(), true)).now, Approval::FullAccess);
        new_sessions::change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(false))).unwrap();
        assert_eq!(mode(&session, &Here::read(home.path(), true)).now, Approval::AskFirst);
    }
}
