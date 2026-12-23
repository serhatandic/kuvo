//! Keeps what counts on every computer (`kuvo_setup::choices`) in step with this computer's own
//! settings files, where every agent and page reads it. A choice changed here, by a page, an agent
//! or by hand, goes to the setup; one the setup accepted from elsewhere is written here.
use std::{collections::BTreeMap, io, path::Path, time::Duration};

use kuvo_os::watch::{FileSet, WatchHub};
use kuvo_setup::{SetupHandle, choices::{self, SetupChoices}};
use kuvo_store::{files, format::ObjectFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{browser::settings as browser, config::{ConfigPaths, SettingsChanged, SettingsRead}};

const FORMAT: ObjectFormat = ObjectFormat::additive("Choices for every computer");
/// What this computer last had in common with its setup, under Kuvo's home.
pub const FILE: &str = "box/setup-choices.json";

/// Each choice kept in the computer's settings, and its key there.
const IN_SETTINGS: [(&str, &str); 4] = [
    (choices::MODEL, "model"),
    (choices::SUBAGENT_MODEL, "subagent_model"),
    (choices::PERMISSIONS, "permissions"),
    (choices::BRANCH_PREFIX, "branch_prefix"),
];
/// Each kept in the browser's, and its key there.
const IN_BROWSER: [(&str, &str); 3] = [
    (choices::SEARCH_ENGINE, "searchEngine"),
    (choices::OFFERS_TO_SAVE, "offersToSave"),
    (choices::NEVER_OFFERED, "never"),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Common {
    /// The setup it was in common with. Another one starts anew.
    #[serde(default)]
    setup: String,
    /// Each choice as this computer and the setup last agreed.
    #[serde(default)]
    agreed: Map<String, Value>,
    /// Each choice made here that the main computer hasn't settled.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sent: BTreeMap<String, Sent>,
    /// What was chosen here before the setup's own replaced it on the first day.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    before: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Sent {
    value: Value,
    operation: String,
    /// The setup's copy here when it was sent: an accepted change comes with a later one.
    sequence: u64,
}

/// What became of a sent change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Waiting,
    Accepted,
    /// Somebody else's change to the same choice counts, or the main computer couldn't take it.
    Declined,
}

/// What to do about each choice.
#[derive(Debug, Default, PartialEq)]
struct Steps {
    /// Changed here: for the setup.
    tell: Map<String, Value>,
    /// Accepted elsewhere: for this computer's files.
    take: Map<String, Value>,
    /// The same on both sides now.
    agreed: Map<String, Value>,
    /// Replaced on the first day, kept beside.
    before: Map<String, Value>,
}

/// `own` is what this computer's files say (null: nothing chosen), `accepted` what the setup has.
/// A choice that can't be read isn't in `own`, and nothing happens to it.
fn steps(own: &Map<String, Value>, accepted: &SetupChoices, common: &Common, fate: impl Fn(&Sent) -> Fate) -> Steps {
    let mut steps = Steps::default();
    for (key, mine) in own {
        let theirs = accepted.fields.get(key);
        if theirs == Some(mine) {
            steps.agreed.insert(key.clone(), mine.clone());
            continue;
        }
        let sent = common.sent.get(key).filter(|sent| &sent.value == mine);
        match sent.map(|sent| (fate(sent), sent.sequence)) {
            // (Accepted, and the copy that says so is on its way.)
            Some((Fate::Accepted, sequence)) if accepted.sequence <= sequence => continue,
            Some((Fate::Waiting, _)) => continue,
            Some(_) => {
                if let Some(theirs) = theirs {
                    steps.take.insert(key.clone(), theirs.clone());
                }
                continue;
            }
            None => {}
        }
        match (theirs, common.agreed.get(key)) {
            // The setup has never had it: the main computer's choice starts it, and so does one
            // made anywhere after the first day.
            (None, agreed) => {
                if agreed.is_some_and(|agreed| agreed != mine) || accepted.primary && !mine.is_null() {
                    steps.tell.insert(key.clone(), mine.clone());
                } else if agreed.is_none() {
                    steps.agreed.insert(key.clone(), mine.clone());
                }
            }
            (Some(_), Some(agreed)) if agreed != mine => {
                steps.tell.insert(key.clone(), mine.clone());
            }
            (Some(theirs), agreed) => {
                steps.take.insert(key.clone(), theirs.clone());
                // The first day here: the setup's counts.
                if agreed.is_none() && !mine.is_null() {
                    steps.before.insert(key.clone(), mine.clone());
                }
            }
        }
    }
    steps
}

/// What this computer's files say now. One that can't be read, or holds what no page offers, is left out.
fn own(paths: &ConfigPaths) -> Map<String, Value> {
    let mut own = Map::new();
    let mut take = |kept: &Map<String, Value>, names: &[(&str, &str)]| {
        for (key, name) in names {
            if let Some(value) = choices::checked(key, kept.get(*name).unwrap_or(&Value::Null)) {
                own.insert((*key).to_owned(), value);
            }
        }
    };
    if paths.owns_settings() && let SettingsRead::Ok(settings) = paths.read_settings() {
        take(&settings, &IN_SETTINGS);
    }
    if let Ok(settings) = browser::kept_for_change(&paths.home.join("browser")) {
        take(&settings, &IN_BROWSER);
    }
    own
}

/// Writes `taken` over `was` in this computer's files. One changed meanwhile stays: it's a choice
/// of its own, seen on the next look.
fn write(paths: &ConfigPaths, taken: &Map<String, Value>, was: &Map<String, Value>) -> Result<(), String> {
    let named = |names: &'static [(&'static str, &'static str)]| {
        names.iter().filter_map(|(key, name)| Some((*name, taken.get(*key)?, was.get(*key).unwrap_or(&Value::Null))))
    };
    let mut failed = None;
    for (name, value, was) in named(&IN_SETTINGS) {
        if let SettingsChanged::Err { status, message, .. } = paths.change_settings(&json!([{ "path": [name], "value": value, "was": was }])) && status != 409 {
            failed = Some(message);
        }
    }
    let theirs: Vec<_> = named(&IN_BROWSER).collect();
    if !theirs.is_empty() && let Err(error) = browser::take(&paths.home.join("browser"), &theirs) {
        failed = Some(error.to_string());
    }
    failed.map_or(Ok(()), Err)
}

fn read(home: &Path) -> io::Result<Common> {
    match FORMAT.read(&home.join(FILE)) {
        Ok(Some(record)) => serde_json::from_value(Value::Object(record.fields)).map_err(io::Error::other),
        Ok(None) => Ok(Common::default()),
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

fn keep(home: &Path, common: &Common) -> io::Result<()> {
    let Value::Object(fields) = serde_json::to_value(common).map_err(io::Error::other)? else {
        unreachable!("a record is an object");
    };
    files::write_secret(&home.join(FILE), FORMAT.encode(fields).to_string().as_bytes())
}

/// One look at both sides. Whether something is on its way or failed, and wants another look soon.
async fn settle(paths: &ConfigPaths, setup: &SetupHandle) -> Result<bool, String> {
    let Some(accepted) = setup.choices() else {
        return Ok(false);
    };
    let blocking = paths.clone();
    let (mut common, own) = tokio::task::spawn_blocking(move || (read(&blocking.home), own(&blocking))).await
        .map_err(|error| error.to_string())
        .and_then(|(common, own)| Ok((common.map_err(|error| error.to_string())?, own)))?;
    let before = common.clone();
    if common.setup != accepted.setup {
        common = Common { setup: accepted.setup.clone(), before: common.before, ..Default::default() };
    }
    let mut fates = BTreeMap::new();
    for sent in common.sent.values() {
        let fate = match setup.edit_status(&sent.operation).await.as_deref() {
            Some("pending") => Fate::Waiting,
            Some("committed") => Fate::Accepted,
            _ => Fate::Declined,
        };
        fates.insert(sent.operation.clone(), fate);
    }
    let steps = steps(&own, &accepted, &common, |sent| fates[&sent.operation]);
    for key in steps.agreed.keys().chain(steps.take.keys()) {
        common.sent.remove(key);
    }
    common.agreed.extend(steps.agreed);
    common.before.extend(steps.before);
    let mut failed = None;
    if !steps.take.is_empty() {
        // (Agreed only once it's written: a stop in between takes it again, and never sends the old one.)
        if common != before {
            keep_in(paths, &common).await?;
        }
        let (blocking, taken, was) = (paths.clone(), steps.take.clone(), own.clone());
        match tokio::task::spawn_blocking(move || write(&blocking, &taken, &was)).await.map_err(|error| error.to_string())? {
            Ok(()) => common.agreed.extend(steps.take),
            Err(error) => failed = Some(error),
        }
    }
    for (key, value) in steps.tell {
        match setup.edit_choices(Map::from_iter([(key.clone(), value.clone())])).await {
            Ok((_, receipt)) => {
                let operation = receipt["operation"].as_str().unwrap_or_default().to_owned();
                common.sent.insert(key, Sent { value, operation, sequence: accepted.sequence });
            }
            Err(refusal) => failed = Some(format!("a change wasn't taken ({})", refusal.status())),
        }
    }
    if common != before {
        keep_in(paths, &common).await?;
    }
    failed.map_or(Ok(!common.sent.is_empty()), Err)
}

async fn keep_in(paths: &ConfigPaths, common: &Common) -> Result<(), String> {
    let (home, common) = (paths.home.clone(), common.clone());
    tokio::task::spawn_blocking(move || keep(&home, &common)).await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// Until the setup's owner is gone.
pub async fn follow(paths: ConfigPaths, mut setup: SetupHandle) {
    let mut files = FileSet::new(WatchHub::default());
    files.set_files(vec![paths.config_file.clone(), paths.home.join("browser/settings.json")]);
    let mut said = None;
    loop {
        let again = match settle(&paths, &setup).await {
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
            _ = soon => {}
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
        SetupChoices { setup: "s".into(), primary, sequence, fields: map(fields) }
    }

    fn common(agreed: Value) -> Common {
        Common { setup: "s".into(), agreed: map(agreed), ..Default::default() }
    }

    fn sent(value: Value, sequence: u64) -> Common {
        Common { sent: BTreeMap::from([("model".into(), Sent { value, operation: "op".into(), sequence })]), ..common(json!({ "model": "a" })) }
    }

    fn never(_: &Sent) -> Fate {
        panic!("nothing was sent")
    }

    #[test]
    fn the_main_computers_choices_start_it_and_only_those_somebody_made() {
        let own = map(json!({ "model": "a", "branchPrefix": null }));
        let made = steps(&own, &setup(true, 0, json!({})), &Common::default(), never);
        assert_eq!((made.tell, made.agreed), (map(json!({ "model": "a" })), map(json!({ "branchPrefix": null }))));
        // Another computer's wait until the main computer's are known.
        assert_eq!(steps(&own, &setup(false, 0, json!({})), &Common::default(), never).tell, Map::new());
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
        assert_eq!(steps(&map(json!({ "model": "b" })), &setup(false, 0, json!({})), &common(json!({ "model": null })), never).tell, map(json!({ "model": "b" })));
    }

    #[test]
    fn a_choice_on_its_way_stays_as_it_was_made_until_the_main_computer_settles_it() {
        let own = map(json!({ "model": "b" }));
        let old = |sequence| setup(false, sequence, json!({ "model": "a" }));
        assert_eq!(steps(&own, &old(9), &sent(json!("b"), 4), |_| Fate::Waiting), Steps::default());
        assert_eq!(steps(&own, &old(4), &sent(json!("b"), 4), |_| Fate::Accepted), Steps::default(), "its copy hasn't come yet");
        assert_eq!(steps(&own, &setup(false, 5, json!({ "model": "b" })), &sent(json!("b"), 4), |_| Fate::Accepted).agreed, own);
        // Somebody else's counts.
        assert_eq!(steps(&own, &setup(false, 5, json!({ "model": "c" })), &sent(json!("b"), 4), |_| Fate::Declined).take, map(json!({ "model": "c" })));
        // Changed again meanwhile: that one goes too.
        assert_eq!(steps(&map(json!({ "model": "d" })), &old(4), &sent(json!("b"), 4), |_| Fate::Waiting).tell, map(json!({ "model": "d" })));
    }
}
