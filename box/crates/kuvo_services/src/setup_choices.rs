//! Keeps what counts on every computer (`kuvo_setup::choices`) in step with this computer's own
//! settings (`settings_store`), where every agent and page reads it. A choice changed here, by a page or
//! an agent, goes to the setup; one the setup accepted from elsewhere is kept here. What this
//! computer and its setup last agreed on is saved with the choices themselves, in one go.
use std::{collections::{BTreeMap, BTreeSet}, io, path::Path, sync::Arc, time::Duration};

use kuvo_agents::program_updates::notices;
use kuvo_protocol::settings_pages::{models::{SUBAGENT_LEVEL, SUGGESTION_LEVEL}, updates::AgentUpdates};
use kuvo_setup::{SetupHandle, choices::{self, Made, SetupChoices}};
use kuvo_store::{kuvo_updates, new_sessions, pins, settings_store::{self, CHOICES_BEFORE, SETUP_CHOICES}};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{browser::settings as browser, config::{ConfigPaths, SettingsChanged, SettingsRead}};

/// Each choice kept in the computer's settings, and its key there.
const IN_SETTINGS: [(&str, &str); 9] = [
    (choices::MODEL, "model"),
    (choices::SUBAGENT_MODEL, "subagent_model"),
    (choices::SUGGESTION_MODEL, kuvo_agents::suggestions::SETTING),
    (choices::SUBAGENT_THINKING, SUBAGENT_LEVEL.key),
    (choices::SUGGESTION_THINKING, SUGGESTION_LEVEL.key),
    (choices::PERMISSIONS, "permissions"),
    (choices::BRANCH_PREFIX, "branch_prefix"),
    (choices::COMMIT_INSTRUCTIONS, "commit_instructions"),
    (choices::PULL_REQUEST_INSTRUCTIONS, "pull_request_instructions"),
];
/// Each kept in the browser's, and its key there.
const IN_BROWSER: [(&str, &str); 3] = [
    (choices::SEARCH_ENGINE, "searchEngine"),
    (choices::OFFERS_TO_SAVE, "offersToSave"),
    (choices::NEVER_OFFERED, "never"),
];

/// What's this computer's own, by its name (`choices::KEEP_AWAKE`): where the box keeps it.
pub trait Own: Send + Sync + 'static {
    fn read(&self) -> Map<String, Value>;
    fn write(&self, name: &str, value: &Value) -> Result<(), String>;
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Common {
    /// The setup it was in common with. Another one starts anew.
    #[serde(default)]
    setup: String,
    /// Each choice as this computer and the setup last agreed.
    #[serde(default)]
    agreed: Map<String, Value>,
    /// What each is here where the setup has never had one, so a later change is told from it.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    alone: Map<String, Value>,
    /// COMPAT(2027-03-25): (since 2026-12-25) what a beta was taking from the setup, noted before it wrote
    /// it here: a value found here after a stop in between is the setup's, never a choice made here. Goes
    /// with `settings_store::earlier_files`.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    taking: Map<String, Value>,
    /// Each choice made here that the main computer hasn't settled, noted before it's sent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sent: BTreeMap<String, Sent>,
    /// Each choice another computer changed, until it's changed here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    changed: BTreeMap<String, Changed>,
    /// When this computer's settings were started over with (Unix ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_over: Option<i64>,
    /// Those of `CHOICES_BEFORE` a page still names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    before: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Sent {
    value: Value,
    operation: String,
    /// The setup's copy here when it was sent: an accepted change comes with a later one.
    sequence: u64,
    /// The choice it changed, as that copy had it (`first`: it had none), and the main computer then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    over: Option<Made>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    first: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    main: String,
    #[serde(default)]
    epoch: u64,
    #[serde(default)]
    members: u64,
    /// The main computer couldn't take it (an older Kuvo): sent again once this one starts again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    held: bool,
}

impl Common {
    /// As `accepted` is looked at, `first` since this computer started, where `own` is kept here.
    fn looks_at(&mut self, accepted: &SetupChoices, first: bool, own: &Map<String, Value>) {
        if self.setup != accepted.setup {
            *self = Self { setup: accepted.setup.clone(), before: std::mem::take(&mut self.before), started_over: self.started_over, ..Self::default() };
        }
        // (Refused by a main computer that may have been updated since.)
        self.sent.retain(|_, sent| !(first && sent.held));
        for (key, value) in std::mem::take(&mut self.taking) {
            if own.get(&key) == Some(&value) {
                self.sent.remove(&key);
                self.agreed.insert(key, value);
            }
        }
    }

    /// The first look at a setup: what's here can be from long before it.
    fn first_look(&self) -> bool {
        self.agreed.is_empty() && self.alone.is_empty()
    }
}

impl Sent {
    /// `accepted` is the copy it's decided on.
    fn new(key: &str, value: Value, operation: String, accepted: &SetupChoices) -> Self {
        let (over, first) = (accepted.made.get(key).cloned(), !accepted.fields.contains_key(key));
        Self { value, operation, sequence: accepted.sequence, over, first, main: accepted.main.clone(), epoch: accepted.epoch, members: accepted.members, held: false }
    }

    /// Whether `accepted` is a copy from before this was accepted. A later copy can be one too, where
    /// something else was changed just before: the main computer takes a change only over the very
    /// choice it was made on, so a copy that still has that one is from before it.
    fn is_after(&self, key: &str, accepted: &SetupChoices) -> bool {
        if self.first || self.over.is_some() {
            accepted.made.get(key) == self.over.as_ref()
        } else {
            accepted.sequence <= self.sequence // COMPAT(2027-06-24): One noted by an earlier Kuvo. Goes when none updates from before `over`.
        }
    }

    /// Whether nobody else changed the choice since, as `accepted` has it: it's still the one this was
    /// made over (or an earlier one made here). `agreed` is what both had.
    fn still_counts(&self, key: &str, accepted: &SetupChoices, agreed: Option<&Value>) -> bool {
        if !self.first && self.over.is_none() {
            let theirs = accepted.fields.get(key);
            return theirs == agreed || theirs == Some(&self.value); // COMPAT(2027-06-24): As in `is_after`.
        }
        self.is_after(key, accepted) || accepted.made.get(key).is_some_and(|made| made.by == accepted.own)
    }

    /// Whether another computer became the main one since (this one can be it again): what the one before
    /// took can be lost with it.
    fn can_be_lost(&self, accepted: &SetupChoices) -> bool {
        if self.epoch > 0 {
            // (Two mains that didn't hear of each other can lead by the same number.)
            return self.epoch != accepted.epoch || (!self.main.is_empty() && self.main != accepted.main);
        }
        !self.main.is_empty() && self.main != accepted.main // COMPAT(2027-06-24): As in `is_after`.
    }

    /// How it went, by the `status` its edit has. (None: it never left.)
    fn fate(&self, status: Option<&str>, accepted: &SetupChoices) -> Fate {
        match status {
            Some("pending") => Fate::Waiting,
            Some("committed") => Fate::Accepted,
            // (Made from a copy older than the main computer's, and there's none newer here yet.)
            Some("refresh") if accepted.sequence <= self.sequence && accepted.members <= self.members && !self.can_be_lost(accepted) => Fate::Waiting,
            Some("refresh") | None => Fate::Stale,
            Some(_) => Fate::Declined,
        }
    }
}

/// A choice another computer changed: who, when (Unix ms), and what it was here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    pub by: String,
    pub at: i64,
    pub was: Value,
}

/// How long a page says that a choice was changed elsewhere.
pub const SAID_MS: i64 = 24 * 3_600_000;

/// What the pages say of the choices, beside their values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    /// Values the notices describe, read together with their authors.
    pub agreed: Map<String, Value>,
    pub changed: BTreeMap<String, Changed>,
    /// Made here, and not at the main computer yet.
    pub waiting: BTreeMap<String, Waiting>,
    /// What was chosen here before the first day, until it was seen.
    pub before: Vec<String>,
}

/// A choice made here that the main computer hasn't settled: its value, and whether that computer has to
/// update first.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub value: Value,
    pub updates: bool,
}

/// As kept here, at `now` (Unix ms). Nothing where it can't be read.
pub fn said(home: &Path, now: i64) -> Said {
    let common = read(home).unwrap_or_default();
    Said {
        agreed: common.agreed,
        changed: common.changed.into_iter().filter(|(_, changed)| now - changed.at < SAID_MS).collect(),
        waiting: common.sent.into_iter().map(|(key, sent)| (key, Waiting { value: sent.value, updates: sent.held })).collect(),
        before: common.before,
    }
}

/// What was chosen here before the first day, for each of `named` that can still be read.
pub fn before_of(home: &Path, named: &[String]) -> Map<String, Value> {
    let Ok(kept) = settings_store::read(home, CHOICES_BEFORE) else { return Map::new() };
    named.iter().filter_map(|key| Some((key.clone(), choices::checked(key, kept.get(key)?)?))).collect()
}

/// Chooses what was here before the first day again: written where it's kept here, it goes to every
/// computer as any choice made here does. The pages no longer name it.
pub fn use_before(paths: &ConfigPaths, named: &[String]) -> Result<(), String> {
    let had = before_of(&paths.home, named);
    if had.len() != named.len() {
        return Err("what was chosen here before can’t be read any more".into());
    }
    let kept = Kept { paths: paths.clone(), own: Arc::new(Nothing), key: String::new() };
    settings_store::together(&paths.home, || {
        let now = kept.read(&SetupChoices::default());
        if let Some(error) = kept.write(&had, &now).into_values().next() {
            return Err(io::Error::other(error));
        }
        // (Permissions can't be changed while this computer can still go back to the version before.)
        let now = kept.read(&SetupChoices::default());
        if had.iter().any(|(key, value)| now.get(key) != Some(value)) {
            return Err(io::Error::other("it can’t be changed just now. Try again in a few minutes"));
        }
        before_seen(&paths.home, named)
    }).map_err(|error| error.to_string())
}

/// Starts over with settings here that can't be read. What the setup has of them, in the copy that's
/// `accepted` here, is there from the first moment, this computer's own too: a rule that's for every
/// computer is never missing, and nothing's taken for taken back here.
pub fn start_over(paths: &ConfigPaths, accepted: Option<&SetupChoices>) -> io::Result<()> {
    let home = &paths.home;
    settings_store::start_over(home, || {
        let mut common = Common { started_over: Some(kuvo_store::now_ms()), ..Common::default() };
        if let Some(accepted) = accepted {
            let kept = Kept { paths: paths.clone(), own: Arc::new(Nothing), key: accepted.own.clone() };
            let known = accepted.fields.iter().filter(|(key, value)| choices::whose(key).is_none_or(|whose| whose == kept.key) && choices::checked(key, value).is_some());
            let known: Map<_, _> = known.map(|(key, value)| (key.clone(), value.clone())).collect();
            let own = |name: &str| known.get(&choices::of_computer(name, &kept.key));
            // (First: where every computer's is Full Access and this one's isn't, that's never allowed here.)
            if let Some(mode) = own(choices::START).and_then(Value::as_str) {
                new_sessions::change_start(home, |start| start.own = Some(mode.to_owned()))?;
            }
            if let Some(may) = own(choices::OTHER_COMPUTERS) {
                new_sessions::change_approvals(home, |approvals| approvals.insert("otherComputers".into(), may.clone()))?;
            }
            if let Some(Value::Object(awake)) = own(choices::KEEP_AWAKE) {
                settings_store::change(home, settings_store::WORK, |work| {
                    work.extend(awake.iter().filter(|(_, on)| on.is_boolean()).map(|(name, on)| (name.clone(), on.clone())));
                    Ok(())
                })?;
            }
            let failed = kept.write(&known, &kept.read(accepted)).into_values().next();
            let none = |value: &Value| value.is_null() || value.as_array().is_some_and(Vec::is_empty);
            let differs = kept.read(accepted).into_iter().find(|(key, now)| known.get(key).is_some_and(|known| known != now && !(none(known) && none(now)))).map(|(key, _)| format!("{key} couldn't be kept"));
            if let Some(error) = failed.or(differs) {
                return Err(io::Error::other(error));
            }
            (common.setup, common.agreed) = (accepted.setup.clone(), known);
        }
        change(home, |now| *now = common)
    })
}

/// No choice of the computer's own.
struct Nothing;

impl Own for Nothing {
    fn read(&self) -> Map<String, Value> {
        Map::new()
    }
    fn write(&self, _: &str, _: &Value) -> Result<(), String> {
        Ok(())
    }
}

/// The person saw what was chosen here before: the pages no longer name it. (It's kept.)
pub fn before_seen(home: &Path, seen: &[String]) -> io::Result<()> {
    change(home, |common| common.before.retain(|key| !seen.contains(key)))
}

/// Chooses `value` for what's another computer's own (`choices::whose`): it counts once that computer
/// has it, however long this one or the main computer is away until then.
pub async fn choose_for(home: &Path, setup: &SetupHandle, key: &str, value: Value) -> Result<(), kuvo_server::Refusal> {
    let failed = |error: String| kuvo_server::Refusal::new(http::StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn’t be saved: {error}"));
    let accepted = setup.choices().ok_or_else(|| failed("this computer has no others".into()))?;
    let operation = choices::operation().map_err(|error| failed(error.to_string()))?;
    let sent = Sent::new(key, value.clone(), operation.clone(), &accepted);
    setup.choose(key, value, operation, None).await?;
    let (home, key) = (home.to_owned(), key.to_owned());
    off(move || change(&home, |common| {
        match accepted.fields.get(&key) {
            Some(value) => common.agreed.insert(key.clone(), value.clone()),
            None => common.agreed.remove(&key),
        };
        common.sent.insert(key, sent);
    })).await.map_err(failed)?.map_err(|error| failed(error.to_string()))
}

/// What became of a sent change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Waiting,
    Accepted,
    /// It was made from too old a copy of the setup: nothing is said of the choice itself.
    Stale,
    /// The main computer couldn't take it.
    Declined,
}

/// What to do about each choice.
#[derive(Debug, Default, PartialEq)]
struct Steps {
    /// Changed here: for the setup.
    tell: Map<String, Value>,
    /// Accepted elsewhere: to be kept here.
    take: Map<String, Value>,
    /// The same on both sides now.
    agreed: Map<String, Value>,
    /// Here alone: the setup has none, or none that came yet.
    alone: Map<String, Value>,
    /// Replaced on the first day, kept beside.
    before: Map<String, Value>,
    /// Sent, and not taken by a main computer that doesn't know of it.
    held: Vec<String>,
}

/// `own` is what's kept here (null: nothing chosen), `accepted` what the setup has.
/// A choice that can't be read isn't in `own`, and nothing happens to it.
fn steps(own: &Map<String, Value>, accepted: &SetupChoices, common: &Common, fate: impl Fn(&Sent) -> Fate) -> Steps {
    let mut steps = Steps::default();
    let first_look = common.first_look();
    for (key, mine) in own {
        let theirs = accepted.fields.get(key);
        let agreed = common.agreed.get(key);
        let pin = choices::pinned(key).is_some();
        // (Nothing's ever unpinned by its absence: that's said.)
        if pin && mine.is_null() {
            steps.take.extend(theirs.map(|theirs| (key.clone(), theirs.clone())));
            continue;
        }
        // Changed again since it was sent: that goes too, but only once the one before is settled. (Told
        // apart from it till then, neither the setup's copy without it nor the one with it counts here.)
        if let Some(sent) = common.sent.get(key).filter(|sent| &sent.value != mine) {
            let settled = match fate(sent) {
                Fate::Waiting => false,
                Fate::Accepted => !sent.is_after(key, accepted) || sent.can_be_lost(accepted),
                Fate::Stale | Fate::Declined => true,
            };
            match theirs {
                _ if !settled => {}
                // (Somebody chose another one meanwhile, or unpinned here, as below.)
                Some(theirs) if theirs != mine && !sent.still_counts(key, accepted, agreed) && !(pin && *mine == json!(false)) => {
                    steps.take.insert(key.clone(), theirs.clone());
                }
                theirs if theirs != Some(mine) => {
                    steps.tell.insert(key.clone(), mine.clone());
                }
                _ => {}
            }
            if !settled || theirs != Some(mine) {
                continue;
            }
        }
        if theirs == Some(mine) {
            steps.agreed.insert(key.clone(), mine.clone());
            continue;
        }
        if let Some(sent) = common.sent.get(key).filter(|sent| &sent.value == mine) {
            match (fate(sent), theirs) {
                (Fate::Waiting, _) => {}
                // (Accepted, and the copy that says so is on its way.)
                (Fate::Accepted, theirs) if theirs.is_none() || sent.is_after(key, accepted) => {
                    if sent.can_be_lost(accepted) {
                        steps.tell.insert(key.clone(), mine.clone());
                    }
                }
                // Nobody else changed it. (Or somebody unpinned it here, and elsewhere it was only
                // moved, or had its place said for it, meanwhile: it's still to be unpinned.)
                (Fate::Stale, theirs) if theirs.is_none() || sent.still_counts(key, accepted, agreed) || pin && *mine == json!(false) => {
                    steps.tell.insert(key.clone(), mine.clone());
                }
                (Fate::Accepted | Fate::Stale, Some(theirs)) => {
                    steps.take.insert(key.clone(), theirs.clone());
                }
                (_, Some(theirs)) if !sent.still_counts(key, accepted, agreed) => {
                    steps.take.insert(key.clone(), theirs.clone());
                }
                _ => steps.held.push(key.clone()),
            }
            continue;
        }
        // The setup's was chosen here, and nothing notes it as sent: this computer stopped just then. What's
        // here now came after it.
        if !(pin && (first_look || common.alone.get(key) == Some(mine))) && theirs.is_some() && accepted.made.get(key).is_some_and(|made| made.by == accepted.own) {
            steps.tell.insert(key.clone(), mine.clone());
            continue;
        }
        if pin {
            let before = agreed.or_else(|| common.alone.get(key));
            // (Nobody pins or unpins but a person. One of two places it was given at once gives way.)
            let chosen = before.map_or(!first_look && *mine == json!(false), |before| before != mine);
            match theirs {
                Some(theirs) if !chosen => steps.take.insert(key.clone(), theirs.clone()),
                // Unpinned before this computer looked at the setup, which can have it: its copy may be on its
                // way. (Where one is here and doesn't have what was agreed on, the setup lost it.)
                None if !chosen && (agreed.is_none() || accepted.sequence == 0) && *mine == json!(false) && !accepted.primary() => steps.alone.insert(key.clone(), mine.clone()),
                _ => steps.tell.insert(key.clone(), mine.clone()),
            };
            continue;
        }
        match (theirs, agreed) {
            // What's this computer's own, only it can say.
            (None, _) if choices::whose(key).is_some() => {
                steps.tell.insert(key.clone(), mine.clone());
            }
            // The setup has never had it: the main computer's choice starts it, and so does one
            // made anywhere after the first day.
            (None, agreed) => {
                let before = agreed.or_else(|| common.alone.get(key));
                // (Nobody chose how sessions start on every computer: the main one, which says that first,
                // has said its own. What was chosen here before stays this computer's alone.)
                let nobody = || accepted.fields.contains_key(&choices::of_computer(key, &accepted.main));
                if key == choices::START && !accepted.primary() && !mine.is_null() && before.is_none_or(|before| before == mine) && nobody() {
                    steps.take.insert(key.clone(), Value::Null);
                    steps.before.insert(key.clone(), mine.clone());
                    continue;
                }
                if before.is_some_and(|before| before != mine) || accepted.primary() && !mine.is_null() {
                    steps.tell.insert(key.clone(), mine.clone());
                } else if before.is_none() {
                    steps.alone.insert(key.clone(), mine.clone());
                }
            }
            (Some(_), Some(agreed)) if agreed != mine => {
                steps.tell.insert(key.clone(), mine.clone());
            }
            (Some(theirs), agreed) => {
                steps.take.insert(key.clone(), theirs.clone());
                // The first of the setup's to come here: it counts.
                if agreed.is_none() && !mine.is_null() && choices::whose(key).is_none() {
                    steps.before.insert(key.clone(), mine.clone());
                }
            }
        }
    }
    steps
}

/// Where one computer keeps its choices.
#[derive(Clone)]
struct Kept {
    paths: ConfigPaths,
    own: Arc<dyn Own>,
    key: String,
}

impl Kept {
    /// What's kept here now. One that can't be read, or holds what no page offers, is
    /// left out. What's pinned in the setup's `accepted` alone is null.
    fn read(&self, accepted: &SetupChoices) -> Map<String, Value> {
        let mut own = Map::new();
        let mut take = |kept: &Map<String, Value>, names: &[(&str, &str)]| {
            for (key, name) in names {
                let kept = kept.get(*name).unwrap_or(&Value::Null);
                // (With more rules than every computer can have, those that hold only here aren't chosen for all.)
                let value = if *key == choices::PERMISSIONS { choices::shared_rules(kept).map(|(shared, _)| shared) } else { choices::checked(key, kept) };
                if let Some(value) = value {
                    own.insert((*key).to_owned(), value);
                }
            }
        };
        if self.paths.owns_settings() && let SettingsRead::Ok(settings) = self.paths.read_settings() {
            take(&settings, &IN_SETTINGS);
        }
        if let Ok(settings) = browser::kept(&self.paths.home) {
            take(&settings, &IN_BROWSER);
        }
        if let Ok(chosen) = new_sessions::read_for_change(&self.paths.home) {
            for (key, value) in [(choices::AGENT, json!(chosen.agent)), (choices::THINKING, json!(chosen.thinking))] {
                own.extend(choices::checked(key, &value).map(|value| (key.to_owned(), value)));
            }
        }
        if let Ok(start) = new_sessions::start(&self.paths.home) {
            own.extend(choices::checked(choices::START, &json!(start.everywhere)).map(|value| (choices::START.to_owned(), value)));
        }
        if let Ok(betas) = kuvo_updates::chosen_betas(&self.paths.home) {
            own.insert(choices::BETAS.into(), json!(betas));
        }
        if let Ok(chosen) = notices::chosen_agent_updates(&self.paths.home) {
            own.insert(choices::AGENT_UPDATES.into(), json!(chosen.map(AgentUpdates::id)));
        }
        for (name, value) in self.own.read() {
            let key = choices::of_computer(&name, &self.key);
            own.extend(choices::checked(&key, &value).map(|value| (key, value)));
        }
        if let Ok(kept) = pins::read(&self.paths.home) {
            own.extend(kept.said().map(|(id, place)| (choices::of_pin(id), place)));
            let theirs = accepted.fields.keys().filter(|key| choices::pinned(key).is_some());
            for key in theirs {
                own.entry(key.clone()).or_insert(Value::Null);
            }
        }
        own
    }

    /// Keeps `taken` over `was` here. One changed meanwhile stays: it's a choice of its own, seen on the
    /// next look. Answers those that couldn't be kept, each with why.
    fn write(&self, taken: &Map<String, Value>, was: &Map<String, Value>) -> BTreeMap<String, String> {
        let home = &self.paths.home;
        let mut failed = BTreeMap::new();
        let mut done = |keys: &[&str], done: Result<(), String>| {
            if let Err(error) = done {
                failed.extend(keys.iter().filter(|key| taken.contains_key(**key)).map(|key| ((*key).to_owned(), error.clone())));
            }
        };
        let words = |error: io::Error| error.to_string();
        let had = |key: &str| was.get(key).unwrap_or(&Value::Null);
        for (key, name) in IN_SETTINGS {
            let Some(value) = taken.get(key) else { continue };
            let beside = if name == "permissions" { self.beside_own_rules(value, had(key)) } else { None };
            let (value, was) = beside.as_ref().map_or((value, had(key)), |(value, was)| (value, was));
            done(&[key], match self.paths.change_settings(&json!([{ "path": [name], "value": value, "was": was }])) {
                SettingsChanged::Err { status, message, .. } if status != 409 => Err(message),
                _ => Ok(()),
            });
        }
        let theirs: Vec<_> = IN_BROWSER.iter().filter_map(|(key, name)| Some((*name, taken.get(*key)?, had(key)))).collect();
        if !theirs.is_empty() {
            done(&IN_BROWSER.map(|(key, _)| key), browser::take(home, &theirs).map_err(words));
        }
        let text = |key: &str| taken.get(key).map(|value| (value.as_str().map(str::to_owned), had(key).as_str().map(str::to_owned)));
        let (agent, thinking) = (text(choices::AGENT), text(choices::THINKING));
        if agent.is_some() || thinking.is_some() {
            done(&[choices::AGENT, choices::THINKING], new_sessions::change(home, |now| {
                for (now, taken) in [(&mut now.agent, agent), (&mut now.thinking, thinking)] {
                    if let Some((value, was)) = taken && *now == was {
                        *now = value;
                    }
                }
            }).map_err(words));
        }
        if let Some((value, was)) = text(choices::START) {
            done(&[choices::START], new_sessions::change_start(home, |start| {
                if start.everywhere == was {
                    start.everywhere = value;
                }
            }).map_err(words));
        }
        if let Some(betas) = taken.get(choices::BETAS) {
            done(&[choices::BETAS], kuvo_updates::chosen_betas(home).and_then(|now| {
                if had(choices::BETAS) == &json!(now) { kuvo_updates::choose_betas(home, betas.as_bool()) } else { Ok(()) }
            }).map_err(words));
        }
        if let Some(chosen) = taken.get(choices::AGENT_UPDATES) {
            done(&[choices::AGENT_UPDATES], notices::chosen_agent_updates(home).and_then(|now| {
                if had(choices::AGENT_UPDATES) == &json!(now.map(AgentUpdates::id)) {
                    notices::choose_agent_updates(home, chosen.as_str().and_then(AgentUpdates::parse))
                } else {
                    Ok(())
                }
            }).map_err(words));
        }
        for (key, value) in taken.iter().filter(|(key, _)| choices::whose(key) == Some(&self.key)) {
            done(&[key], self.own.write(key.split(':').next().unwrap_or_default(), value));
        }
        let pinned: Vec<_> = taken.iter().filter_map(|(key, value)| Some((choices::pinned(key)?, value, had(key)))).collect();
        if !pinned.is_empty() {
            let keys: Vec<_> = taken.keys().map(String::as_str).filter(|key| choices::pinned(key).is_some()).collect();
            done(&keys, pins::change(home, |kept| {
                for (id, value, was) in pinned {
                    kept.take(id, value, was);
                }
            }).map_err(words));
        }
        failed
    }

    /// The rules in `taken` with those that hold only here, and all there are here now, where they're
    /// still `was` for every computer. None: there are no others.
    fn beside_own_rules(&self, taken: &Value, was: &Value) -> Option<(Value, Value)> {
        let SettingsRead::Ok(settings) = self.paths.read_settings() else { return None };
        let now = settings.get("permissions")?;
        let (shared, mut alone) = choices::shared_rules(now)?;
        let mut rules = taken.as_array().cloned().unwrap_or_default();
        alone.retain(|own| !rules.iter().any(|rule| rule["action"] == own["action"] && rule["resource"] == own["resource"]));
        if shared != *was {
            return None;
        }
        rules.extend(alone);
        Some((if rules.is_empty() { Value::Null } else { Value::Array(rules) }, now.clone()))
    }
}

fn read(home: &Path) -> io::Result<Common> {
    Ok(serde_json::from_value(Value::Object(settings_store::read(home, SETUP_CHOICES)?))?)
}

fn change<T>(home: &Path, change: impl FnOnce(&mut Common) -> T) -> io::Result<T> {
    settings_store::change(home, SETUP_CHOICES, |kept| {
        let mut common = serde_json::from_value(Value::Object(kept.clone()))?;
        let made = change(&mut common);
        if let Value::Object(fields) = serde_json::to_value(common)? {
            *kept = fields;
        }
        Ok(made)
    })
}

/// Keeps what was chosen here beside, before anything else takes its place.
fn keep_before(home: &Path, before: &Map<String, Value>) -> io::Result<()> {
    settings_store::change(home, CHOICES_BEFORE, |kept| {
        for (key, value) in before {
            // (The first is what the person had.)
            kept.entry(key.clone()).or_insert_with(|| value.clone());
        }
        Ok(())
    })
}

/// One look at both sides. Whether something is on its way, and wants another look soon.
async fn settle(kept: &Kept, setup: &SetupHandle, accepted: SetupChoices, first: bool) -> Result<bool, String> {
    let words = |error: io::Error| error.to_string();
    let (blocking, theirs) = (kept.clone(), accepted.clone());
    let (common, mut own) = off(move || (read(&blocking.paths.home), blocking.read(&theirs))).await?;
    let mut common = common.map_err(words)?;
    common.looks_at(&accepted, first, &own);
    // (What was chosen here for another computer is followed until the setup has it.)
    let key = kept.key.clone();
    let others = move |of: &str| choices::whose(of).is_some_and(|whose| whose != key);
    own.extend(common.sent.iter().filter(|(key, _)| others(key)).map(|(key, sent)| (key.clone(), sent.value.clone())));
    let (mut fates, mut never_left) = (BTreeMap::new(), BTreeSet::new());
    for sent in common.sent.values() {
        let fate = match setup.edit_status(&sent.operation).await {
            Ok(status) => {
                if status.is_none() {
                    never_left.insert(sent.operation.clone());
                }
                sent.fate(status.as_deref(), &accepted)
            }
            Err(_) => Fate::Waiting,
        };
        fates.insert(sent.operation.clone(), fate);
    }
    let mut steps = steps(&own, &accepted, &common, |sent| fates[&sent.operation]);
    let mut sending = BTreeMap::new();
    for (key, value) in std::mem::take(&mut steps.tell) {
        // (One that never left goes as it was noted: written anew each time, that alone would start the next look.)
        let noted = common.sent.get(&key).filter(|sent| sent.value == value && never_left.contains(&sent.operation));
        let operation = match noted {
            Some(sent) => sent.operation.clone(),
            None => choices::operation().map_err(|error| error.to_string())?,
        };
        sending.insert(key.clone(), Sent::new(&key, value, operation, &accepted));
    }
    let look = Look { kept: kept.clone(), accepted: accepted.clone(), first, own, known: common.sent, started_over: common.started_over, steps };
    let (sending, mut failed) = off(move || look.keep(sending, others)).await?.map_err(words)?;
    for (key, sent) in sending {
        // (Another computer's own that left has no choice to be over.)
        let over = choices::whose(&key).is_none().then_some(&accepted);
        // (Where it isn't taken, its note stays: the next look asks how it stands, and decides again on one that never left.)
        if let Err(refusal) = setup.choose(&key, sent.value, sent.operation, over).await {
            failed = Some(format!("a change wasn't taken ({})", refusal.status()));
        }
    }
    let home = kept.paths.home.clone();
    let now = off(move || read(&home)).await?.map_err(words)?;
    failed.map_or(Ok(now.sent.values().any(|sent| !sent.held)), Err)
}

/// What a look at both sides came to: what's `own` here, what of it was on its way (`known`), and what to do.
struct Look {
    kept: Kept,
    accepted: SetupChoices,
    first: bool,
    own: Map<String, Value>,
    known: BTreeMap<String, Sent>,
    started_over: Option<i64>,
    steps: Steps,
}

impl Look {
    /// Keeps here what's taken from the setup, with that they agree on it, and notes what's `sending`:
    /// all in one go, so a stop at any moment leaves nothing to guess. Answers what's to be sent,
    /// and why something couldn't be kept.
    fn keep(self, mut sending: BTreeMap<String, Sent>, others: impl Fn(&str) -> bool) -> io::Result<(BTreeMap<String, Sent>, Option<String>)> {
        let Self { kept, accepted, first, own, known, started_over, mut steps } = self;
        let home = &kept.paths.home;
        settings_store::together(home, || {
            // (What was looked at isn't here any more: that says nothing of what's here now.)
            if read(home)?.started_over != started_over {
                return Ok((BTreeMap::new(), None));
            }
            // How sessions start stays as it was here: the setup's counts beside it, as this computer's own.
            let own_start = steps.before.remove(choices::START);
            if let Some(mode) = own_start.as_ref().and_then(Value::as_str) {
                new_sessions::change_start(home, |start| { start.own.get_or_insert(mode.to_owned()); })?;
            }
            let failed = kept.write(&steps.take, &own);
            steps.take.retain(|key, _| !failed.contains_key(key));
            steps.before.retain(|key, _| !failed.contains_key(key));
            if !steps.before.is_empty() {
                keep_before(home, &steps.before)?;
            }
            change(home, |now| {
                now.looks_at(&accepted, first, &own);
                // (One may have been chosen for another computer since: that counts.)
                let since: BTreeSet<_> = now.sent.iter().filter(|(key, sent)| known.get(*key) != Some(*sent)).map(|(key, _)| key.clone()).collect();
                for all in [&mut steps.agreed, &mut steps.take] {
                    all.retain(|key, _| !since.contains(key));
                }
                sending.retain(|key, _| !since.contains(key));
                for key in steps.agreed.keys().chain(steps.take.keys()) {
                    now.sent.remove(key);
                }
                for key in steps.take.keys() {
                    let made = accepted.made.get(key).filter(|made| made.by != accepted.own);
                    // (A pin says itself where it is.)
                    let said = choices::pinned(key).is_none() && !steps.before.contains_key(key) && !others(key) && !(own_start.is_some() && key == choices::START);
                    match made.filter(|_| said) {
                        Some(made) => now.changed.insert(key.clone(), Changed { by: made.by.clone(), at: made.at, was: own.get(key).cloned().unwrap_or_default() }),
                        None => now.changed.remove(key),
                    };
                }
                now.before.extend(steps.before.into_iter().map(|(key, _)| key).filter(|key| !now.before.contains(key)).collect::<Vec<_>>());
                now.agreed.extend(steps.agreed);
                now.agreed.extend(steps.take);
                now.alone.extend(steps.alone);
                now.alone.retain(|key, _| !now.agreed.contains_key(key));
                for (key, sent) in &sending {
                    now.changed.remove(key);
                    now.sent.insert(key.clone(), sent.clone());
                }
                for key in steps.held.iter().filter(|key| !since.contains(*key)) {
                    // (It isn't this computer's to keep: the page shows that computer's again.)
                    if others(key) {
                        now.sent.remove(key);
                    } else if let Some(sent) = now.sent.get_mut(key) {
                        sent.held = true;
                    }
                }
            })?;
            Ok((sending, failed.into_values().next()))
        })
    }
}

async fn off<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())
}

/// What was written for commits and for pull requests alone, each with what it's called in the one
/// text every agent is given.
const WRITTEN_APART: [(&str, &str); 2] = [("commit_instructions", "Commits"), ("pull_request_instructions", "Pull requests")];

/// The part of the one text that says `written`, which was kept apart as `named`.
fn part(named: &str, written: &str) -> String {
    format!("{named}:{}{written}", if written.contains('\n') { '\n' } else { ' ' })
}

/// What was written apart goes into the one text, on the computer that has it for the others. It's
/// taken from its old place only once it's there.
async fn into_one_text(paths: &ConfigPaths, setup: &SetupHandle) -> Result<(), String> {
    if setup.choices().is_some_and(|accepted| !accepted.primary()) || !paths.owns_settings() {
        return Ok(());
    }
    let reading = paths.clone();
    let SettingsRead::Ok(settings) = off(move || reading.read_settings()).await? else { return Ok(()) };
    let apart: Vec<_> = WRITTEN_APART.into_iter().filter_map(|(key, named)| Some((key, named, settings.get(key)?.as_str()?))).collect();
    if apart.is_empty() {
        return Ok(());
    }
    let now = setup.instructions();
    let missing: Vec<_> = apart.iter().filter(|(.., written)| !written.trim().is_empty()).map(|(_, named, written)| part(named, written.trim())).filter(|part| !now.contains(part)).collect();
    if !missing.is_empty() {
        setup.add_to_instructions(&missing.join("\n")).await.map_err(|refusal| format!("they weren't taken ({})", refusal.status()))?;
    }
    let changes: Vec<_> = apart.iter().map(|(key, _, written)| json!({ "path": [key], "value": null, "was": written })).collect();
    let writing = paths.clone();
    match off(move || writing.change_settings(&json!(changes))).await? {
        SettingsChanged::Err { message, .. } => Err(message),
        SettingsChanged::Ok(_) => Ok(()),
    }
}

/// Waits until this computer can't go back any more to a version that keeps the choices elsewhere.
/// That one would find what's noted as agreed beside its own old values, and tell those to every
/// computer as chosen there.
async fn update_kept(home: &Path) {
    loop {
        let home = home.to_owned();
        if off(move || settings_store::settle(&home)).await.unwrap_or_default() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// Until the setup's owner is gone.
pub async fn follow(paths: ConfigPaths, own: Arc<dyn Own>, mut setup: SetupHandle) {
    update_kept(&paths.home).await;
    let mut kept = Kept { paths, own, key: String::new() };
    let mut chosen = settings_store::changes(&kept.paths.home, settings_store::AREAS);
    let (mut said, mut first) = (None, true);
    let mut unmoved = None;
    loop {
        let moved = into_one_text(&kept.paths, &setup).await.err();
        if let Some(error) = moved.as_ref().filter(|_| moved != unmoved) {
            eprintln!("bringing commit and pull request instructions into your instructions: {error}");
        }
        unmoved = moved;
        let again = match setup.choices() {
            None => false,
            Some(accepted) => {
                kept.key.clone_from(&accepted.own);
                match settle(&kept, &setup, accepted, std::mem::take(&mut first)).await {
                    Ok(on_its_way) => {
                        said = None;
                        on_its_way
                    }
                    Err(error) => {
                        if said.as_ref() != Some(&error) {
                            eprintln!("keeping the choices for every computer: {error}");
                            said = Some(error);
                        }
                        true
                    }
                }
            }
        };
        let soon = async {
            match again {
                true => tokio::time::sleep(Duration::from_secs(20)).await,
                false => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = setup.changed() => if !changed { return },
            () = chosen.changed() => {}
            () = soon => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn setup(primary: bool, sequence: u64, fields: Value) -> SetupChoices {
        let main = if primary { "here" } else { "main" };
        SetupChoices { setup: "s".into(), own: "here".into(), main: main.into(), epoch: 1, sequence, members: 1, fields: map(fields), made: BTreeMap::new() }
    }

    fn common(agreed: Value) -> Common {
        Common { setup: "s".into(), agreed: map(agreed), ..Default::default() }
    }

    fn sent(value: Value, sequence: u64) -> Common {
        Common { sent: BTreeMap::from([("model".into(), Sent { value, operation: "op".into(), sequence, ..Sent::default() })]), ..common(json!({ "model": "a" })) }
    }

    fn never(_: &Sent) -> Fate {
        panic!("nothing was sent")
    }

    /// A computer whose setup has `accepted`, after it kept what a look at it came to.
    fn looked(home: &Path, accepted: &SetupChoices) -> Common {
        let kept = Kept { paths: ConfigPaths::for_home(home, true), own: Arc::new(Nothing), key: "here".into() };
        let (own, mut common) = (kept.read(accepted), read(home).unwrap());
        common.looks_at(accepted, false, &own);
        let steps = steps(&own, accepted, &common, never);
        let look = Look { kept, accepted: accepted.clone(), first: false, own, known: common.sent, started_over: common.started_over, steps };
        look.keep(BTreeMap::new(), |_| false).unwrap();
        read(home).unwrap()
    }

    /// While permissions can't be changed yet, nothing is: not which versions its updater gets either.
    #[test]
    fn what_was_here_before_is_used_whole_or_not_at_all() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let trial = home.join("run/previous");
        kuvo_store::files::write_atomic(&trial, b"versions/older/bin").unwrap();
        settings_store::Settings::of(home).start().unwrap();
        let before = map(json!({ "betas": true, "model": "a/a", "permissions": [{ "action": "shell", "resource": "*", "effect": "deny" }] }));
        let named: Vec<_> = before.keys().cloned().collect();
        keep_before(home, &before).unwrap();
        change(home, |common| common.before = named.clone()).unwrap();
        let paths = ConfigPaths::for_home(home, true);
        let kept = || {
            let settings = settings_store::read(home, settings_store::SETTINGS).unwrap();
            (kuvo_updates::chosen_betas(home).unwrap(), settings.contains_key("model"), settings.contains_key("permissions"), read(home).unwrap().before.len())
        };
        assert_eq!(use_before(&paths, &named).unwrap_err(), "it can’t be changed just now. Try again in a few minutes");
        assert_eq!(kept(), (None, false, false, 3));
        std::fs::remove_file(trial).unwrap();
        use_before(&paths, &named).unwrap();
        assert_eq!(kept(), (Some(true), true, true, 0));
    }

    /// A beta wrote what it took and stopped before it noted that; then it changed elsewhere again.
    #[test]
    fn what_a_beta_had_only_taken_never_counts_as_chosen_here() {
        for (key, had, taken, later) in [("pin:bot_a", json!(4), json!(false), json!(9)), ("model", json!("a"), json!("b"), json!("c"))] {
            let one = |value: &Value| Map::from_iter([(key.to_owned(), value.clone())]);
            let copy = setup(false, 8, Value::Object(one(&later)));
            let sent = BTreeMap::from([(key.to_owned(), Sent { value: had.clone(), operation: "op".into(), ..Sent::default() })]);
            for (here, sent) in [(&taken, sent), (&had, BTreeMap::new())] {
                let mut stopped = Common { taking: one(&taken), sent, ..common(Value::Object(one(&had))) };
                stopped.looks_at(&copy, true, &one(here));
                assert_eq!(steps(&one(here), &copy, &stopped, never).take, one(&later), "{key}");
            }
        }
    }

    #[test]
    fn the_main_computers_choices_start_it_and_only_those_somebody_made() {
        let own = map(json!({ "model": "a", "branchPrefix": null }));
        let made = steps(&own, &setup(true, 0, json!({})), &Common::default(), never);
        assert_eq!((made.tell, made.alone, made.agreed), (map(json!({ "model": "a" })), map(json!({ "branchPrefix": null })), Map::new()));
        // Another computer's wait until the main computer's are known.
        let waits = steps(&own, &setup(false, 0, json!({})), &Common::default(), never);
        assert_eq!((waits.tell, waits.alone.clone(), waits.agreed), (Map::new(), own.clone(), Map::new()));
        // Once they are, what was here is kept beside: it was never the setup's.
        let alone = Common { setup: "s".into(), alone: waits.alone, ..Default::default() };
        let came = steps(&own, &setup(false, 3, json!({ "model": "theirs", "branchPrefix": "x/" })), &alone, never);
        assert_eq!((came.take, came.before), (map(json!({ "model": "theirs", "branchPrefix": "x/" })), map(json!({ "model": "a" }))));
    }

    /// What a computer does by itself is nobody's choice. Told as one, a computer that was only
    /// started would count as used, and the main computer's would replace what somebody chose elsewhere.
    #[test]
    fn a_computer_where_nobody_chose_has_nothing_to_tell() {
        let home = tempfile::tempdir().unwrap();
        let kept = Kept { paths: ConfigPaths::for_home(home.path(), true), own: Arc::new(Nothing), key: String::new() };
        let own = kept.read(&SetupChoices::default());
        assert!(!own.is_empty() && own.values().all(Value::is_null), "{own:?}");
        assert_eq!(steps(&own, &setup(true, 0, json!({})), &Common::default(), never).tell, Map::new());
        // One somebody made is told, also where it's what held anyway, and one taken is kept.
        assert!(kept.write(&map(json!({ (choices::AGENT_UPDATES): "asks" })), &own).is_empty());
        let chosen = kept.read(&SetupChoices::default());
        assert_eq!(steps(&chosen, &setup(true, 0, json!({})), &Common::default(), never).tell, map(json!({ (choices::AGENT_UPDATES): "asks" })));
    }

    #[test]
    fn how_sessions_started_here_is_never_said_of_every_computer_where_nobody_chose() {
        let own = map(json!({ "startMode": "acceptEdits" }));
        let alone = Common { setup: "s".into(), alone: own.clone(), ..Default::default() };
        // Not known yet: the main computer hasn't said how its own start.
        assert_eq!(steps(&own, &setup(false, 2, json!({})), &Common::default(), never).alone, own);
        let said = |primary| setup(primary, 3, Value::Object(Map::from_iter([(choices::of_computer(choices::START, if primary { "here" } else { "main" }), Value::Null)])));
        for known in [&Common::default(), &alone] {
            let made = steps(&own, &said(false), known, never);
            assert_eq!((made.take, made.before, made.tell, made.alone), (map(json!({ "startMode": null })), own.clone(), Map::new(), Map::new()));
        }
        // Chosen for every computer since, or on the main one, it's told.
        let later = map(json!({ "startMode": "auto" }));
        assert_eq!(steps(&later, &said(false), &alone, never).tell, later);
        assert_eq!(steps(&later, &said(false), &common(json!({ "startMode": null })), never).tell, later);
        assert_eq!(steps(&own, &said(true), &Common::default(), never).tell, own);
    }

    #[test]
    fn on_the_first_day_the_setups_choice_counts_and_the_one_here_is_kept_beside() {
        let made = steps(&map(json!({ "model": "mine", "branchPrefix": null })), &setup(false, 3, json!({ "model": "a", "branchPrefix": "x/" })), &Common::default(), never);
        assert_eq!(made.take, map(json!({ "model": "a", "branchPrefix": "x/" })));
        assert_eq!(made.before, map(json!({ "model": "mine" })), "nothing was chosen for the other");
        assert!(made.tell.is_empty());
    }

    #[test]
    fn a_choice_made_here_goes_to_the_setup_and_one_made_elsewhere_comes_here() {
        let agreed = common(json!({ "model": "a", "branchPrefix": "x/" }));
        let made = steps(&map(json!({ "model": "b", "branchPrefix": "x/" })), &setup(false, 4, json!({ "model": "a", "branchPrefix": "y/" })), &agreed, never);
        assert_eq!((made.tell, made.take, made.before), (map(json!({ "model": "b" })), map(json!({ "branchPrefix": "y/" })), Map::new()));
        // Taking a choice back is one too.
        assert_eq!(steps(&map(json!({ "model": null })), &setup(false, 4, json!({ "model": "a" })), &agreed, never).tell, map(json!({ "model": null })));
        // One the setup never had, made on any computer after the first day.
        assert_eq!(steps(&map(json!({ "model": "b" })), &setup(false, 0, json!({})), &Common { setup: "s".into(), alone: map(json!({ "model": null })), ..Default::default() }, never).tell, map(json!({ "model": "b" })));
    }

    #[test]
    fn a_choice_on_its_way_stays_as_it_was_made_until_the_main_computer_settles_it() {
        let own = map(json!({ "model": "b" }));
        let old = |sequence| setup(false, sequence, json!({ "model": "a" }));
        assert_eq!(steps(&own, &old(9), &sent(json!("b"), 4), |_| Fate::Waiting), Steps::default());
        assert_eq!(steps(&own, &old(4), &sent(json!("b"), 4), |_| Fate::Accepted), Steps::default(), "its copy hasn't come yet");
        assert_eq!(steps(&own, &setup(false, 5, json!({ "model": "b" })), &sent(json!("b"), 4), |_| Fate::Accepted).agreed, own);
        // Somebody else's counts.
        for fate in [Fate::Stale, Fate::Declined] {
            assert_eq!(steps(&own, &setup(false, 5, json!({ "model": "c" })), &sent(json!("b"), 4), |_| fate).take, map(json!({ "model": "c" })));
        }
        // Made from too old a copy, and nobody else changed it: it's sent again, and never lost.
        assert_eq!(steps(&own, &old(5), &sent(json!("b"), 4), |_| Fate::Stale).tell, own);
        // A main computer that can't take it: it stays as it was made here.
        let held = steps(&own, &old(5), &sent(json!("b"), 4), |_| Fate::Declined);
        assert_eq!((held.held, held.take, held.tell), (vec!["model".to_owned()], Map::new(), Map::new()));
    }

    /// (The setup's copy of the first must never come back over the second.)
    #[test]
    fn a_choice_changed_again_before_the_first_is_settled_stays_and_goes_after_it() {
        for (second, first) in [("d", json!({ "model": "a" })), ("d", json!({})), ("a", json!({ "model": "a" }))] {
            let own = map(json!({ "model": second }));
            let mut known = sent(json!("b"), 4);
            if first == json!({}) {
                known.agreed.clear();
            }
            // Not settled, or settled in a copy that hasn't come: nothing happens to it.
            assert_eq!(steps(&own, &setup(true, 4, first.clone()), &known, |_| Fate::Waiting), Steps::default());
            assert_eq!(steps(&own, &setup(true, 4, first.clone()), &known, |_| Fate::Accepted), Steps::default());
            let after = steps(&own, &setup(true, 5, json!({ "model": "b" })), &known, |_| Fate::Accepted);
            assert_eq!((after.tell, after.take, after.before), (own, Map::new(), Map::new()));
        }
    }

    /// (This computer stopped after the setup took it and before that was noted here.)
    #[test]
    fn an_earlier_choice_made_here_never_comes_back_over_a_later_one() {
        let own = map(json!({ "model": "later" }));
        let theirs = |by: &str| SetupChoices {
            made: BTreeMap::from([("model".into(), choices::Made { by: by.into(), at: 1 })]),
            ..setup(true, 5, json!({ "model": "earlier" }))
        };
        for known in [Common::default(), common(json!({ "model": "first" })), common(json!({ "model": "later" }))] {
            let made = steps(&own, &theirs("here"), &known, never);
            assert_eq!((made.tell, made.take, made.before), (own.clone(), Map::new(), Map::new()));
        }
        assert_eq!(steps(&own, &theirs("mini"), &common(json!({ "model": "later" })), never).take, map(json!({ "model": "earlier" })));
    }

    #[test]
    fn a_computers_own_is_told_by_it_alone_and_changed_from_anywhere() {
        let key = choices::of_computer(choices::OTHER_COMPUTERS, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let own = |on: bool| Map::from_iter([(key.clone(), json!(on))]);
        assert_eq!(steps(&own(true), &setup(false, 3, json!({})), &Common::default(), never).tell, own(true), "on the first day too");
        let theirs = SetupChoices { fields: own(false), ..setup(false, 4, json!({})) };
        let agreed = Common { setup: "s".into(), agreed: own(true), ..Default::default() };
        let made = steps(&own(true), &theirs, &agreed, never);
        assert_eq!((made.take, made.before), (own(false), Map::new()));
    }

    #[test]
    fn a_pin_goes_from_any_computer_at_once_and_is_never_unpinned_by_its_absence() {
        let home = tempfile::tempdir().unwrap();
        let kept = Kept { paths: ConfigPaths::for_home(home.path(), true), own: Arc::new(Nothing), key: String::new() };
        let now = pins::Now { chief: None, there: &|_| true };
        pins::change(home.path(), |pins| pins.pin("bot_a", None, &now)).unwrap().unwrap();
        // A computer that isn't the main one tells its first.
        let alone = setup(false, 0, json!({}));
        assert_eq!(steps(&kept.read(&alone), &alone, &Common::default(), never).tell, map(json!({ "pin:bot_a": 0 })));
        // One pinned elsewhere comes here, also where this computer had it once and lost it.
        let theirs = setup(false, 3, json!({ "pin:bot_a": 7, "pin:bot_b": 9, "pin:bot_c": false }));
        for known in [Common::default(), common(json!({ "pin:bot_b": 9 }))] {
            let own = kept.read(&theirs);
            let made = steps(&own, &theirs, &known, never);
            assert_eq!((&made.take, &made.before, &made.tell.contains_key("pin:bot_b")), (&theirs.fields, &Map::new(), &false));
            assert!(kept.write(&made.take, &own).is_empty());
            assert_eq!(pins::read(home.path()).unwrap().order(&now), ["bot_a", "bot_b"]);
            settings_store::change(home.path(), settings_store::PINS, |kept| { kept.clear(); Ok(()) }).unwrap();
        }
        // Unpinned here while this computer was away, it's unpinned for all, however its place was
        // said or changed elsewhere meanwhile; a move that comes late gives way.
        let late = |mine: Value| Common { sent: BTreeMap::from([("pin:bot_a".into(), Sent { value: mine, operation: "op".into(), sequence: 2, ..Sent::default() })]), ..common(json!({})) };
        for (mine, tells) in [(json!(false), true), (json!(3), false)] {
            let own = map(json!({ "pin:bot_a": mine.clone() }));
            let made = steps(&own, &theirs, &late(mine), |_| Fate::Stale);
            assert_eq!((made.tell.contains_key("pin:bot_a"), made.take.contains_key("pin:bot_a")), (tells, !tells));
        }
        // One that can't be read tells nothing and takes nothing.
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("box")).unwrap();
        std::fs::write(home.path().join("box/pins.json"), "{").unwrap();
        let kept = Kept { paths: ConfigPaths::for_home(home.path(), true), ..kept };
        assert!(!kept.read(&theirs).keys().any(|key| choices::pinned(key).is_some()));
    }

    /// Taken again and again as it changes elsewhere, it's never told as chosen here: what's here and
    /// that both agree on it are saved together.
    #[test]
    fn what_was_only_taken_never_counts_as_chosen_here() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::for_home(home.path(), true);
        assert!(matches!(paths.change_settings(&json!([{ "path": ["model"], "value": "a/a" }])), SettingsChanged::Ok(_)));
        change(home.path(), |now| *now = common(json!({ "model": "a/a", "pin:bot_a": 4 }))).unwrap();
        pins::change(home.path(), |kept| kept.take("bot_a", &json!(4), &Value::Null)).unwrap();
        for (sequence, (model, pin)) in [("b/b", json!(false)), ("c/c", json!(9)), ("d/d", json!(false))].into_iter().enumerate() {
            let theirs = setup(false, 8 + sequence as u64, json!({ "model": model, "pin:bot_a": pin }));
            let now = looked(home.path(), &theirs);
            assert_eq!((&now.agreed["model"], &now.agreed["pin:bot_a"], now.sent.len()), (&json!(model), &pin, 0));
            assert_eq!(settings_store::read(home.path(), settings_store::SETTINGS).unwrap()["model"], model);
            assert_eq!(settings_store::read(home.path(), settings_store::PINS).unwrap()["bot_a"], pin);
        }
    }

    /// A computer that joins again, before the setup's choices came to it, has nothing to unpin.
    #[test]
    fn an_old_unpin_is_never_sent_by_a_computer_that_joins_again() {
        let (gone, empty) = (map(json!({ "pin:bot_a": false, "model": null })), setup(false, 0, json!({})));
        let back = setup(false, 5, json!({ "pin:bot_a": 7 }));
        // To another setup, and to the one it was in.
        for known in [Common { setup: "s".into(), ..Default::default() }, common(json!({ "pin:bot_a": false, "model": null }))] {
            let look = steps(&gone, &empty, &known, never);
            assert_eq!(look.tell, Map::new());
            let known = Common { alone: look.alone, ..known };
            assert_eq!(steps(&gone, &back, &known, never).take, back.fields);
            // Unpinned here since, it's unpinned for all.
            let pinned = Common { agreed: map(json!({ "pin:bot_a": 7 })), ..known };
            assert_eq!(steps(&gone, &back, &pinned, never).tell, map(json!({ "pin:bot_a": false })));
        }
        // The main computer's own starts the setup.
        assert!(steps(&gone, &setup(true, 0, json!({})), &Common::default(), never).tell.contains_key("pin:bot_a"));
    }

    /// The setup never had one before, and what comes first is a copy from before the main computer
    /// took it.
    #[test]
    fn a_first_choice_is_kept_until_its_copy_comes_and_sent_again_where_it_got_lost() {
        let copy = |sequence, main: &str, value: Option<&str>| SetupChoices {
            main: main.into(),
            epoch: if main == "main" { 1 } else { 2 },
            made: value.map(|_| ("model".into(), Made { by: "here".into(), at: 1 })).into_iter().collect(),
            ..setup(false, sequence, value.map_or(json!({}), |value| json!({ "model": value })))
        };
        let sent = Sent::new("model", json!("b"), "op".into(), &copy(5, "main", None));
        let known = Common { setup: "s".into(), alone: map(json!({ "model": null })), sent: BTreeMap::from([("model".into(), sent)]), ..Common::default() };
        let look = |mine: &str, accepted: SetupChoices| steps(&map(json!({ "model": mine })), &accepted, &known, |_| Fate::Accepted);
        for mine in ["b", "c"] {
            assert_eq!(look(mine, copy(6, "main", None)), Steps::default());
            // That computer went away with it.
            assert_eq!(look(mine, copy(9, "lab", None)).tell, map(json!({ "model": mine })));
        }
        assert_eq!(look("c", copy(7, "main", Some("b"))).tell, map(json!({ "model": "c" })));
    }

    /// Unpinned just before this computer stopped, with nothing noted yet of its being sent.
    #[test]
    fn unpinned_just_before_this_computer_stopped_it_stays_unpinned() {
        let (own, theirs) = (map(json!({ "pin:bot_a": false })), setup(false, 3, json!({ "pin:bot_a": 0 })));
        let looked = Common { alone: map(json!({ "model": null })), ..common(json!({})) };
        let made = steps(&own, &theirs, &looked, never);
        assert_eq!((made.tell, made.take), (own.clone(), Map::new()));
        // A computer that only joins doesn't unpin it for the others.
        assert_eq!(steps(&own, &theirs, &common(json!({})), never).take, theirs.fields);
        // Pinned again elsewhere after they agreed that it isn't: that counts.
        assert_eq!(steps(&own, &theirs, &common(json!({ "pin:bot_a": false })), never).take, theirs.fields);
    }

    /// The main computer took a change made here, and the copy that comes first is of something else
    /// changed just before it: this one is neither given up for what it replaced nor sent again after.
    #[test]
    fn a_change_that_was_taken_is_kept_until_its_copy_comes_whatever_comes_before_it() {
        let made = |by: &str, at: i64| Made { by: by.into(), at };
        let copy = |sequence: u64, value: Value, by: Made| SetupChoices { made: BTreeMap::from([("pin:bot_a".into(), by)]), ..setup(false, sequence, json!({ "pin:bot_a": value })) };
        let (own, over) = (map(json!({ "pin:bot_a": false })), made("main", 100));
        let sent = Sent::new("pin:bot_a", json!(false), "op".into(), &copy(5, json!(0), over.clone()));
        let known = Common { sent: BTreeMap::from([("pin:bot_a".into(), sent)]), ..common(json!({})) };
        let look = |own: &Map<String, Value>, accepted: SetupChoices| steps(own, &accepted, &known, |_| Fate::Accepted);
        assert_eq!(look(&own, copy(6, json!(0), over.clone())), Steps::default());
        assert_eq!(look(&own, copy(7, json!(false), made("here", 200))).agreed, own);
        // Changed again here meanwhile: that goes once the first has come, never over the older copy.
        let again = map(json!({ "pin:bot_a": 9 }));
        assert_eq!(look(&again, copy(6, json!(0), over.clone())), Steps::default());
        assert_eq!(look(&again, copy(7, json!(false), made("here", 200))).tell, again);
        // Changed elsewhere after it: that counts.
        assert_eq!(look(&own, copy(8, json!(4), made("lab", 300))).take, map(json!({ "pin:bot_a": 4 })));
        // The computer that took it isn't the main one any more, and nobody else has it.
        assert_eq!(look(&own, SetupChoices { main: "lab".into(), epoch: 2, ..copy(9, json!(0), over) }).tell, own);
    }

    /// A change that was refused, or never left, goes again only while nobody else chose since.
    #[test]
    fn a_change_that_has_to_go_again_never_goes_over_a_later_one_and_never_gives_way_to_an_earlier() {
        let made = |by: &str, at: i64| Made { by: by.into(), at };
        let copy = |sequence, value: &str, by: Made| SetupChoices { made: BTreeMap::from([("model".into(), by)]), ..setup(false, sequence, json!({ "model": value })) };
        let look = |mine: &str, over: SetupChoices, now: SetupChoices, fate| {
            let sent = Sent::new("model", json!(mine), "op".into(), &over);
            let known = Common { sent: BTreeMap::from([("model".into(), sent)]), ..common(json!({ "model": "a" })) };
            steps(&map(json!({ "model": mine })), &now, &known, |_| fate)
        };
        // Chosen twice here, and only the first got there: "a" is still what both agreed on last.
        let first = copy(6, "b", made("here", 200));
        for now in [first.clone(), copy(7, "b", made("here", 200))] {
            assert_eq!(look("c", first.clone(), now.clone(), Fate::Stale).tell, map(json!({ "model": "c" })));
            assert_eq!(look("c", first.clone(), now, Fate::Declined).held, ["model"]);
        }
        // Chosen twice here while it was away, and changed elsewhere after both.
        for fate in [Fate::Stale, Fate::Accepted, Fate::Declined] {
            let known = Sent::new("model", json!("b"), "op".into(), &copy(5, "a", made("main", 100)));
            let known = Common { sent: BTreeMap::from([("model".into(), known)]), ..common(json!({ "model": "a" })) };
            let look = steps(&map(json!({ "model": "c" })), &copy(8, "y", made("main", 300)), &known, |_| fate);
            assert_eq!((look.tell, look.take), (Map::new(), map(json!({ "model": "y" }))));
        }
        // Changed elsewhere and changed back there: that's a later choice, though it's the same value.
        let old = copy(5, "a", made("main", 100));
        for fate in [Fate::Stale, Fate::Declined] {
            assert_eq!(look("b", old.clone(), copy(8, "a", made("main", 300)), fate).take, map(json!({ "model": "a" })));
        }
        assert_eq!(look("b", old.clone(), copy(8, "a", made("main", 100)), Fate::Stale).tell, map(json!({ "model": "b" })));
    }

    /// The main computer went away and came back as it, and the setup's choices began again meanwhile.
    /// Or a computer was removed: its own choices went with it, and no other was made.
    #[test]
    fn a_refused_change_waits_for_a_newer_copy_and_never_past_another_main_computer() {
        let copy = |epoch, sequence| SetupChoices { epoch, ..setup(false, sequence, json!({ "model": "a" })) };
        let sent = Sent::new("model", json!("b"), "op".into(), &copy(4, 40));
        assert_eq!(sent.fate(Some("refresh"), &copy(4, 40)), Fate::Waiting);
        assert_eq!(sent.fate(Some("refresh"), &copy(4, 41)), Fate::Stale);
        assert_eq!(sent.fate(Some("refresh"), &copy(6, 3)), Fate::Stale);
        assert_eq!(sent.fate(Some("refresh"), &SetupChoices { members: 2, ..copy(4, 40) }), Fate::Stale);
    }

    #[test]
    fn the_first_look_brings_no_old_unpin_back_and_loses_no_new_one() {
        let (seven, unpinned) = (setup(false, 4, json!({ "pin:bot_a": 7 })), setup(false, 4, json!({ "pin:bot_a": false })));
        let joins = |pin: Value| {
            let home = tempfile::tempdir().unwrap();
            pins::change(home.path(), |kept| kept.take("bot_a", &pin, &Value::Null)).unwrap();
            home
        };
        let place = |home: &Path| settings_store::read(home, settings_store::PINS).unwrap()["bot_a"].clone();
        // An old unpin gives way, also where it was this computer that pinned it before it was new here.
        for made in [None, Some(Made { by: "here".into(), at: 1 })] {
            let home = joins(json!(false));
            looked(home.path(), &SetupChoices { made: made.map(|made| ("pin:bot_a".into(), made)).into_iter().collect(), ..seven.clone() });
            assert_eq!(place(home.path()), json!(7));
        }
        // Both had it unpinned, and it's pinned elsewhere since.
        let home = joins(json!(false));
        looked(home.path(), &unpinned);
        looked(home.path(), &seven);
        assert_eq!(place(home.path()), json!(7));
        // Unpinned here after the first look: that's somebody's choice.
        let home = joins(json!(3));
        let known = looked(home.path(), &seven);
        assert_eq!(steps(&map(json!({ "pin:bot_a": false })), &seven, &known, never).tell, map(json!({ "pin:bot_a": false })));
    }

    /// Its settings couldn't be read, and it started over: what it had chosen itself, for every computer or
    /// for this one, is here at once and is never told as taken back.
    #[test]
    fn a_computer_that_started_over_has_what_the_setup_has_and_tells_nothing() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let paths = ConfigPaths::for_home(home, true);
        // (A computer's key.)
        let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let own = |name: &str| choices::of_computer(name, key);
        let mut shared = map(json!({
            "model": "a/a", "agentUpdates": "early", "searchEngine": "kagi", "pin:bot_a": 7, "betas": true, "startMode": "fullAccess",
            "permissions": [{ "action": "shell", "resource": "git push *", "effect": "deny" }],
        }));
        shared.extend([(own(choices::START), json!("askFirst")), (own(choices::OTHER_COMPUTERS), json!(false)), (own(choices::KEEP_AWAKE), json!({ "keepsAwake": false, "awakeOnBattery": null }))]);
        let another = choices::of_computer(choices::OTHER_COMPUTERS, "BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let accepted = SetupChoices {
            own: key.into(),
            made: shared.keys().map(|name| (name.clone(), Made { by: key.into(), at: 1 })).collect(),
            fields: shared.clone().into_iter().chain([(another.clone(), json!(true))]).collect(),
            ..setup(true, 9, json!({}))
        };
        kuvo_store::files::write_atomic(&home.join(kuvo_updates::FILE), br#"{"betas":false}"#).unwrap();
        kuvo_store::files::write_atomic(&home.join(settings_store::FILE), b"damaged").unwrap();
        // A look at what was here before, which ends only once this has started over.
        let kept = Kept { paths: paths.clone(), own: Arc::new(Nothing), key: key.into() };
        let nothing: Map<_, _> = shared.keys().map(|name| (name.clone(), Value::Null)).collect();
        let look = Look { kept: kept.clone(), accepted: accepted.clone(), first: false, own: Map::new(), known: BTreeMap::new(), started_over: None, steps: Steps { agreed: nothing, ..Steps::default() } };
        start_over(&paths, Some(&accepted)).unwrap();
        look.keep(BTreeMap::new(), |_| false).unwrap();
        let common = read(home).unwrap();
        assert_eq!((&common.agreed, common.agreed.contains_key(&another)), (&shared, false));
        let start = new_sessions::start(home).unwrap();
        assert_eq!((start.everywhere.as_deref(), start.own.as_deref()), (Some("fullAccess"), Some("askFirst")));
        let approvals = new_sessions::approvals(home);
        assert_eq!((&approvals["otherComputers"], approvals.get("fullAccess")), (&json!(false), None));
        assert_eq!(settings_store::read(home, settings_store::WORK).unwrap(), map(json!({ "keepsAwake": false })));
        let steps = steps(&kept.read(&accepted), &accepted, &common, never);
        assert_eq!((steps.tell, steps.take), (Map::new(), Map::new()));
        // Without a copy all is as at first.
        settings_store::change(home, settings_store::SETTINGS, |kept| { kept.insert("permissions".into(), json!("by hand")); Ok(()) }).unwrap();
        start_over(&paths, None).unwrap();
        assert!(read(home).unwrap().agreed.is_empty() && kept.read(&SetupChoices::default()).get("model") == Some(&Value::Null));
    }

    /// The main computer was one from before the choices for a while, and the setup lost them.
    #[test]
    fn an_unpin_the_setup_had_and_lost_is_said_again() {
        let own = map(json!({ "pin:bot_a": false }));
        assert_eq!(steps(&own, &setup(false, 9, json!({ "model": "a" })), &common(own.clone().into()), never).tell, own);
    }

    #[test]
    fn what_was_chosen_before_is_kept_once_and_named_until_it_was_seen() {
        let home = tempfile::tempdir().unwrap();
        keep_before(home.path(), &map(json!({ "model": "a" }))).unwrap();
        keep_before(home.path(), &map(json!({ "model": "b", "agent": "codex-cli" }))).unwrap();
        assert_eq!(settings_store::read(home.path(), CHOICES_BEFORE).unwrap(), map(json!({ "model": "a", "agent": "codex-cli" })));
        change(home.path(), |common| common.before = vec!["model".into(), "agent".into()]).unwrap();
        before_seen(home.path(), &["model".into()]).unwrap();
        assert_eq!(said(home.path(), 0).before, ["agent"]);
        assert_eq!(before_of(home.path(), &["model".into(), "thinking".into()]), map(json!({ "model": "a" })), "one that was never here isn't made up");
    }

    #[test]
    fn a_change_made_elsewhere_is_said_for_a_day() {
        let home = tempfile::tempdir().unwrap();
        let changed = Changed { by: "mini".into(), at: 1_000, was: json!("London") };
        change(home.path(), |common| { common.changed.insert("model".into(), changed.clone()); }).unwrap();
        assert_eq!(said(home.path(), 2_000).changed["model"], changed);
        assert!(said(home.path(), 1_000 + SAID_MS).changed.is_empty());
    }
}
