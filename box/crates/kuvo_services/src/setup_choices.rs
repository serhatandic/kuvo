//! Keeps what counts on every computer (`kuvo_setup::choices`) in step with this computer's own
//! settings files, where every agent and page reads it. A choice changed here, by a page, an agent
//! or by hand, goes to the setup; one the setup accepted from elsewhere is written here.
use std::{collections::BTreeMap, io, path::{Path, PathBuf}, sync::Arc, time::Duration};

use kuvo_agents::program_updates::notices;
use kuvo_os::watch::{FileSet, WatchHub};
use kuvo_protocol::settings_pages::{models::{SUBAGENT_LEVEL, SUGGESTION_LEVEL}, updates::AgentUpdates};
use kuvo_setup::{SetupHandle, choices::{self, Made, SetupChoices}};
use kuvo_store::{files, format::ObjectFormat, kuvo_updates, new_sessions, pins, settings_store};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{browser::settings as browser, config::{ConfigPaths, SettingsChanged, SettingsRead}};

const FORMAT: ObjectFormat = ObjectFormat::additive("Choices for every computer");
/// What this computer last had in common with its setup, under Kuvo's home.
pub const FILE: &str = "box/setup-choices.json";
const BEFORE_FORMAT: ObjectFormat = ObjectFormat::additive("Choices before every computer shared them");
/// What was chosen here before the setup's own counted here too, for the person to look up.
pub const BEFORE: &str = "box/choices-before.json";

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
    /// What's being taken from the setup: noted before it's written here, so a value
    /// found there after a stop in between is known as the setup's, never as a choice made here.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    taking: Map<String, Value>,
    /// Each choice made here that the main computer hasn't settled, noted before it's sent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sent: BTreeMap<String, Sent>,
    /// Each choice another computer changed, until it's changed here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    changed: BTreeMap<String, Changed>,
    /// Those of `BEFORE` a page still names.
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
    /// As `accepted` is looked at, `first` since this computer started, where `own` is in its files.
    fn looks_at(&mut self, accepted: &SetupChoices, first: bool, own: &Map<String, Value>) {
        if self.setup != accepted.setup {
            *self = Self { setup: accepted.setup.clone(), before: std::mem::take(&mut self.before), ..Self::default() };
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

    /// Notes what's here before `steps` is done. A stop on the first look then never makes it the first
    /// again: each pin still as it is in `own` gives way as it did, and one unpinned since is somebody's choice.
    fn begins(&mut self, steps: &Steps, own: &Map<String, Value>) {
        if self.first_look() {
            let pins = own.iter().filter(|(key, value)| choices::pinned(key).is_some() && !value.is_null() && !steps.tell.contains_key(*key));
            self.alone.extend(pins.map(|(key, value)| (key.clone(), value.clone())));
        }
        self.alone.extend(steps.alone.clone());
        self.taking = steps.take.clone();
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
            return self.epoch != accepted.epoch;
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
    let Ok(Some(kept)) = BEFORE_FORMAT.read(&home.join(BEFORE)) else { return Map::new() };
    named.iter().filter_map(|key| Some((key.clone(), choices::checked(key, kept.fields.get("choices")?.get(key)?)?))).collect()
}

/// Chooses what was here before the first day again: written where it's kept here, it goes to every
/// computer as any choice made here does. The pages no longer name it.
pub fn use_before(paths: &ConfigPaths, named: &[String]) -> Result<(), String> {
    let words = |error: io::Error| error.to_string();
    let had = before_of(&paths.home, named);
    if had.len() != named.len() {
        return Err("what was chosen here before can’t be read any more".into());
    }
    let kept = Kept { paths: paths.clone(), own: Arc::new(Nothing), key: String::new() };
    let now = kept.read(&SetupChoices::default());
    kept.write(&had, &now)?;
    // (One changed at that very moment stays as it was changed.)
    let now = kept.read(&SetupChoices::default());
    if had.iter().any(|(key, value)| now.get(key) != Some(value)) {
        return Err("it was changed just now. Try again".into());
    }
    before_seen(&paths.home, named).map_err(words)?;
    look();
    Ok(())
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

/// The person saw what was chosen here before: the pages no longer name it. (Its file stays.)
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
        if let Ok(settings) = browser::kept_for_change(&self.paths.home.join("browser")) {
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
        if let Ok(betas) = kuvo_updates::betas_for_change(&self.paths.home) {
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

    /// Writes `taken` over `was` here. One changed meanwhile stays: it's a choice
    /// of its own, seen on the next look.
    fn write(&self, taken: &Map<String, Value>, was: &Map<String, Value>) -> Result<(), String> {
        let named = |names: &'static [(&'static str, &'static str)]| {
            names.iter().filter_map(|(key, name)| Some((*name, taken.get(*key)?, was.get(*key).unwrap_or(&Value::Null))))
        };
        let mut failed = None;
        for (name, value, was) in named(&IN_SETTINGS) {
            let beside = if name == "permissions" { self.beside_own_rules(value, was) } else { None };
            let (value, was) = beside.as_ref().map_or((value, was), |(value, was)| (value, was));
            if let SettingsChanged::Err { status, message, .. } = self.paths.change_settings(&json!([{ "path": [name], "value": value, "was": was }])) && status != 409 {
                failed = Some(message);
            }
        }
        let theirs: Vec<_> = named(&IN_BROWSER).collect();
        if !theirs.is_empty() && let Err(error) = browser::take(&self.paths.home.join("browser"), &theirs) {
            failed = Some(error.to_string());
        }
        let text = |key: &str| taken.get(key).map(|value| (value.as_str().map(str::to_owned), was.get(key).and_then(Value::as_str).map(str::to_owned)));
        let (agent, thinking) = (text(choices::AGENT), text(choices::THINKING));
        if (agent.is_some() || thinking.is_some()) && let Err(error) = new_sessions::change(&self.paths.home, |now| {
            for (now, taken) in [(&mut now.agent, agent), (&mut now.thinking, thinking)] {
                if let Some((value, was)) = taken && *now == was {
                    *now = value;
                }
            }
        }) {
            failed = Some(error.to_string());
        }
        if let Some((value, was)) = text(choices::START) && let Err(error) = new_sessions::change_start(&self.paths.home, |start| {
            if start.everywhere == was {
                start.everywhere = value;
            }
        }) {
            failed = Some(error.to_string());
        }
        let same = |key: &str, now: Value| was.get(key).unwrap_or(&Value::Null) == &now;
        if let Some(betas) = taken.get(choices::BETAS) {
            let done = kuvo_updates::betas_for_change(&self.paths.home)
                .and_then(|now| if same(choices::BETAS, json!(now)) { kuvo_updates::choose_betas(&self.paths.home, betas.as_bool()) } else { Ok(()) });
            failed = done.err().map(|error| error.to_string()).or(failed);
        }
        if let Some(chosen) = taken.get(choices::AGENT_UPDATES) {
            let done = notices::chosen_agent_updates(&self.paths.home).and_then(|now| {
                if same(choices::AGENT_UPDATES, json!(now.map(AgentUpdates::id))) {
                    notices::choose_agent_updates(&self.paths.home, chosen.as_str().and_then(AgentUpdates::parse))
                } else {
                    Ok(())
                }
            });
            failed = done.err().map(|error| error.to_string()).or(failed);
        }
        for (key, value) in taken.iter().filter(|(key, _)| choices::whose(key) == Some(&self.key)) {
            if let Err(error) = self.own.write(key.split(':').next().unwrap_or_default(), value) {
                failed = Some(error);
            }
        }
        let theirs: Vec<_> = taken.iter().filter_map(|(key, value)| Some((choices::pinned(key)?, value, was.get(key).unwrap_or(&Value::Null)))).collect();
        if !theirs.is_empty() && let Err(error) = pins::change(&self.paths.home, |kept| {
            for (id, value, was) in theirs {
                kept.take(id, value, was);
            }
        }) {
            failed = Some(error.to_string());
        }
        failed.map_or(Ok(()), Err)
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

    fn files(&self) -> Vec<PathBuf> {
        let home = &self.paths.home;
        vec![self.paths.config_file.clone(), home.join("browser/settings.json"), home.join(FILE), home.join(kuvo_updates::FILE)]
    }
}

fn read(home: &Path) -> io::Result<Common> {
    match FORMAT.read(&home.join(FILE)) {
        Ok(Some(record)) => serde_json::from_value(Value::Object(record.fields)).map_err(io::Error::other),
        Ok(None) => Ok(Common::default()),
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

/// Changes what's kept, in turn with the pages.
fn change(home: &Path, change: impl FnOnce(&mut Common)) -> io::Result<()> {
    files::create_private_dirs(&home.join("box"))?;
    let _lock = kuvo_store::locks::file_lock(&home.join("box/.setup-choices.lock"))?;
    let before = read(home)?;
    let mut common = before.clone();
    change(&mut common);
    if common == before {
        return Ok(());
    }
    let Value::Object(fields) = serde_json::to_value(common).map_err(io::Error::other)? else {
        unreachable!("a record is an object");
    };
    files::write_secret(&home.join(FILE), FORMAT.encode(fields).to_string().as_bytes())
}

/// Adds what was chosen here to its file, before anything else is written over it.
fn keep_before(home: &Path, before: &Map<String, Value>) -> io::Result<()> {
    let file = home.join(BEFORE);
    let mut kept = match BEFORE_FORMAT.read(&file) {
        Ok(record) => record.map(|record| record.fields).unwrap_or_default(),
        Err(error) => return Err(io::Error::other(error.to_string())),
    };
    let choices = kept.entry("choices").or_insert_with(|| json!({}));
    for (key, value) in before {
        // (The first is what the person had. A look that ended halfway says it once more.)
        if choices.get(key).is_none() {
            choices[key] = value.clone();
        }
    }
    files::write_secret(&file, serde_json::to_string_pretty(&BEFORE_FORMAT.encode(kept)).map_err(io::Error::other)?.as_bytes())
}

/// One look at both sides. Whether something is on its way, and wants another look soon.
async fn settle(kept: &Kept, setup: &SetupHandle, accepted: SetupChoices, first: bool) -> Result<bool, String> {
    let words = |error: io::Error| error.to_string();
    let (blocking, theirs) = (kept.clone(), accepted.clone());
    let (common, mut own) = off(move || (read(&blocking.paths.home), blocking.read(&theirs))).await?;
    let mut common = common.map_err(words)?;
    let mut known = common.sent.clone();
    common.looks_at(&accepted, first, &own);
    // (What was chosen here for another computer is followed until the setup has it.)
    let others = |key: &str| choices::whose(key).is_some_and(|whose| whose != kept.key);
    own.extend(common.sent.iter().filter(|(key, _)| others(key)).map(|(key, sent)| (key.clone(), sent.value.clone())));
    let (mut fates, mut never_left) = (BTreeMap::new(), Vec::new());
    for sent in common.sent.values() {
        let fate = match setup.edit_status(&sent.operation).await {
            Ok(status) => {
                if status.is_none() {
                    never_left.push(sent.operation.clone());
                }
                sent.fate(status.as_deref(), &accepted)
            }
            Err(_) => Fate::Waiting,
        };
        fates.insert(sent.operation.clone(), fate);
    }
    let mut steps = steps(&own, &accepted, &common, |sent| fates[&sent.operation]);
    // How sessions start stays as it was here: the setup's counts beside it, as this computer's own.
    let stays = steps.before.remove(choices::START).and_then(|mode| Some(mode.as_str()?.to_owned()));
    let own_start = stays.is_some();
    if let Some(mode) = stays {
        let home = kept.paths.home.clone();
        off(move || new_sessions::change_start(&home, |start| { start.own.get_or_insert(mode); })).await?.map_err(words)?;
    }
    let mut failed = None;
    // (Agreed only once it's written: a stop in between takes it again, and never sends the old one.)
    if !steps.before.is_empty() {
        let (home, before) = (kept.paths.home.clone(), steps.before.clone());
        off(move || keep_before(&home, &before)).await?.map_err(words)?;
    }
    // Noted before any of it is done: a stop at any moment from here leaves nothing to guess.
    let mut sending = BTreeMap::new();
    let mut noting = common.clone();
    noting.begins(&steps, &own);
    for (key, value) in std::mem::take(&mut steps.tell) {
        // (One that never left goes as it was noted: written anew each time, that alone would start the next look.)
        let noted = common.sent.get(&key).filter(|sent| sent.value == value && never_left.contains(&sent.operation));
        let operation = match noted {
            Some(sent) => sent.operation.clone(),
            None => choices::operation().map_err(|error| error.to_string())?,
        };
        sending.insert(key.clone(), Sent::new(&key, value, operation, &accepted));
    }
    if !steps.take.is_empty() || !sending.is_empty() {
        let noted_sending = sending.clone();
        let (home, sending, looked, own) = (kept.paths.home.clone(), sending.clone(), accepted.clone(), own.clone());
        common = off(move || {
            let mut noted = Common::default();
            change(&home, |now| {
                now.looks_at(&looked, first, &own);
                (now.taking, now.alone) = (noting.taking, noting.alone);
                noted = now.clone();
                now.sent.extend(sending);
            }).map(|()| noted)
        }).await?.map_err(words)?;
        known = common.sent.clone();
        known.extend(noted_sending);
    }
    let mut taken = Map::new();
    let mut taking = Map::new();
    if !steps.take.is_empty() {
        let (blocking, take, was) = (kept.clone(), steps.take.clone(), own.clone());
        match off(move || blocking.write(&take, &was)).await? {
            Ok(()) => taken = steps.take,
            // (Some of it can be written.)
            Err(error) => (failed, taking) = (Some(error), steps.take),
        }
    }
    let mut sent = BTreeMap::new();
    for (key, sending) in sending {
        // (Another computer's own that left has no choice to be over.)
        let over = choices::whose(&key).is_none().then_some(&accepted);
        match setup.choose(&key, sending.value.clone(), sending.operation.clone(), over).await {
            Ok(_) => {}
            // (Its note stays: the next look asks how it stands, and decides again on one that never left.)
            Err(refusal) => failed = Some(format!("a change wasn't taken ({})", refusal.status())),
        }
        sent.insert(key, sending);
    }
    let not_here: Vec<String> = own.keys().filter(|key| others(key)).cloned().collect();
    let (home, was) = (kept.paths.home.clone(), own);
    let on_its_way = off(move || {
        let mut on_its_way = false;
        change(&home, |now| {
            // (The pages change only what they still name.)
            let named = now.before.clone();
            let mut next = common;
            if next.setup == now.setup {
                next.before = named;
            }
            // (And one may have been chosen for another computer since.)
            for (key, sent) in now.sent.iter().filter(|(key, sent)| known.get(*key) != Some(*sent)) {
                next.sent.insert(key.clone(), sent.clone());
                match now.agreed.get(key) {
                    Some(value) => next.agreed.insert(key.clone(), value.clone()),
                    None => next.agreed.remove(key),
                };
            }
            let added: Vec<String> = now.sent.iter().filter(|(key, sent)| known.get(*key) != Some(*sent)).map(|(key, _)| key.clone()).collect();
            for key in steps.agreed.keys().chain(taken.keys()).chain(sent.keys()) {
                if !added.contains(key) {
                    next.sent.remove(key);
                }
            }
            for key in sent.keys() {
                next.changed.remove(key);
            }
            for key in taken.keys() {
                let made = accepted.made.get(key).filter(|made| made.by != accepted.own);
                match made.filter(|_| !steps.before.contains_key(key) && !not_here.contains(key) && !(own_start && key == choices::START)) {
                    // (A pin says itself where it is.)
                    Some(_) if choices::pinned(key).is_some() => None,
                    Some(made) => next.changed.insert(key.clone(), Changed { by: made.by.clone(), at: made.at, was: was.get(key).cloned().unwrap_or_default() }),
                    None => next.changed.remove(key),
                };
            }
            next.before.extend(steps.before.into_iter().map(|(key, _)| key).filter(|key| !next.before.contains(key)).collect::<Vec<_>>());
            next.agreed.extend(steps.agreed);
            next.agreed.extend(taken);
            next.taking = taking;
            next.alone.extend(steps.alone);
            next.alone.retain(|key, _| !next.agreed.contains_key(key));
            next.sent.extend(sent);
            for key in &steps.held {
                // (It isn't this computer's to keep: the page shows that computer's again.)
                if not_here.contains(key) {
                    next.sent.remove(key);
                } else if let Some(sent) = next.sent.get_mut(key) {
                    sent.held = true;
                }
            }
            on_its_way = next.sent.values().any(|sent| !sent.held);
            *now = next;
        }).map(|()| on_its_way)
    }).await?.map_err(words)?;
    failed.map_or(Ok(on_its_way), Err)
}

async fn off<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())
}

/// Told by whatever changes one of these settings, so it goes to the setup at once: macOS can be
/// long in saying that a file changed. (What's changed by hand is seen by its file.)
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub fn look() {
    CHANGED.notify_one();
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
    let mut files = FileSet::new(WatchHub::default());
    files.set_files(kept.files());
    let mut chosen = settings_store::changes(settings_store::AREAS);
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
            _ = files.changed() => {}
            _ = chosen.changed() => {}
            () = CHANGED.notified() => {}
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
        kept.write(&map(json!({ (choices::AGENT_UPDATES): "asks" })), &own).unwrap();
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
            kept.write(&made.take, &own).unwrap();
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

    /// What a stop leaves behind says whether a value was taken or chosen here.
    #[test]
    fn what_was_only_taken_before_a_stop_never_counts_as_chosen_here() {
        for (key, had, taken, later) in [("pin:bot_a", json!(4), json!(false), json!(9)), ("model", json!("a"), json!("b"), json!("c"))] {
            let one = |value: &Value| Map::from_iter([(key.to_owned(), value.clone())]);
            let copy = setup(false, 8, Value::Object(one(&later)));
            let on_its_way = BTreeMap::from([(key.to_owned(), Sent { value: had.clone(), operation: "op".into(), ..Sent::default() })]);
            // Written, and this computer stopped before it noted that; then it changed elsewhere again.
            let mut stopped = Common { taking: one(&taken), sent: on_its_way, ..common(Value::Object(one(&had))) };
            stopped.looks_at(&copy, true, &one(&taken));
            assert_eq!(steps(&one(&taken), &copy, &stopped, never).take, one(&later), "{key}");
            // Stopped before it was written: it's taken now.
            let mut stopped = Common { taking: one(&taken), ..common(Value::Object(one(&had))) };
            stopped.looks_at(&copy, true, &one(&had));
            assert_eq!(steps(&one(&had), &copy, &stopped, never).take, one(&later), "{key}");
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

    /// This computer stops on its first look at a setup, once that's noted and before any of it is done.
    #[test]
    fn a_stop_on_the_first_look_brings_no_old_unpin_back_and_loses_no_new_one() {
        let own = |pin: Value| map(json!({ "model": null, "pin:bot_a": pin }));
        let (seven, unpinned) = (setup(false, 4, json!({ "pin:bot_a": 7 })), setup(false, 4, json!({ "pin:bot_a": false })));
        let stopped = |own: &Map<String, Value>, accepted: &SetupChoices| {
            let mut known = common(json!({}));
            known.begins(&steps(own, accepted, &known, never), own);
            known
        };
        // An old unpin gives way, on the first look and again after the stop.
        let old = own(json!(false));
        let mut known = stopped(&old, &seven);
        known.looks_at(&seven, true, &old);
        let look = steps(&old, &seven, &known, never);
        assert_eq!((look.take, look.tell), (map(json!({ "pin:bot_a": 7 })), Map::new()));
        // Also where it was this computer that pinned it, before it was new here.
        let mine = SetupChoices { made: BTreeMap::from([("pin:bot_a".into(), Made { by: "here".into(), at: 1 })]), ..seven.clone() };
        assert_eq!(steps(&old, &mine, &known, never).tell, Map::new());
        // Both had it unpinned, and it's pinned elsewhere meanwhile.
        assert_eq!(steps(&old, &seven, &stopped(&old, &unpinned), never).take, map(json!({ "pin:bot_a": 7 })));
        // Unpinned here after the stop: that's somebody's choice.
        assert_eq!(steps(&old, &seven, &stopped(&own(json!(3)), &seven), never).tell, map(json!({ "pin:bot_a": false })));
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
        std::fs::create_dir(home.path().join("box")).unwrap();
        keep_before(home.path(), &map(json!({ "model": "a" }))).unwrap();
        keep_before(home.path(), &map(json!({ "model": "b", "agent": "codex-cli" }))).unwrap();
        let kept: Value = serde_json::from_slice(&std::fs::read(home.path().join(BEFORE)).unwrap()).unwrap();
        assert_eq!(kept["choices"], json!({ "model": "a", "agent": "codex-cli" }));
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
