//! The coding agents' update notices: where agents wait for the person to say so, "Codex
//! 0.161.0 is available" as soon as the box knows of a newer version than the one installed (with
//! Update where Kuvo Code can update it); where they update by themselves, "Codex updated to 0.161.0" once the version
//! moved on. One per program and version, kept in `agents/update-notices.json` across restarts:
//! served in the bell until it no longer holds or is dismissed there. Seen and retired are distinct
//! so acknowledging a version does not remove its available action. The box decides and words
//! them; clients draw them.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex as Plain,
};

use kuvo_protocol::settings_pages::updates::AgentUpdates;
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::removed::EarlyVersions;
use super::{Maintenance, UpdateResult, compare_versions, lock, now_ms};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Available,
    Updated,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Updated => "updated",
        }
    }
}

/// The outcome of an update asked of this notice's program. Kept with the row, not
/// with the client that clicked it. Interrupted attempts are checked again on startup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Progress {
    Updating,
    Updated,
    Failed { message: String },
    Interrupted,
}

/// A notice as it's kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Notice {
    /// The same ID for an offered version and the result of updating to it.
    id: String,
    program: String,
    name: String,
    kind: Kind,
    /// The version that's out, or that it updated to.
    version: String,
    /// The version it had: installed then, or before it updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    at: u64,
    // Keep the actionable metadata too, so a restart can serve the same notice
    // before the next version check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updates: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    seen: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<Progress>,
}

/// A notice as a client gets it: the box's words, and what can be done about it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Served {
    pub id: String,
    pub program: String,
    /// The agent's own sign-in, whose update route updates its program.
    pub provider: String,
    pub kind: Kind,
    pub version: String,
    pub title: String,
    pub body: String,
    pub at: u64,
    #[serde(skip)]
    pub seen: bool,
    #[serde(skip)]
    pub from: Option<String>,
    /// `update`: `POST kuvo/agents/api/kuvo/updates/<provider>`. None where Kuvo Code can't.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    // Progress is published in the retained bell's data map, not the legacy notice route.
    #[serde(skip)]
    pub progress: Option<Progress>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Action {
    pub id: &'static str,
    pub label: &'static str,
}

/// What a program is now, as the box reads it to decide.
#[derive(Clone, Debug)]
pub struct ProgramNow {
    pub program: String,
    pub name: String,
    pub provider: String,
    pub maintenance: Maintenance,
    /// Kuvo Code can update it (its installer is known).
    pub updates: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Kept {
    notices: Vec<Notice>,
    /// Each program's version when last read, to tell an update that happened since.
    versions: Map<String, Value>,
    // Remember the last check's mode so a change emits a fresh bell projection.
    // The actual setting (not this cache) decides visibility at startup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    automatic: bool,
    /// Whether OpenCode's notices have switched from the private distribution
    /// to the computer's PATH installation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    computer_opencode: bool,
}

impl Kept {
    fn active(&self, automatic: bool) -> Vec<&Notice> {
        let mut newest = BTreeMap::<&str, &Notice>::new();
        for notice in &self.notices {
            if notice.retired || (automatic && notice.kind == Kind::Available) {
                continue;
            }
            let installed = self.versions.get(&notice.program).and_then(Value::as_str);
            let holds = match notice.kind {
                Kind::Available => installed.is_none_or(|installed| {
                    compare_versions(installed, &notice.version).is_lt()
                        || matches!(notice.progress, Some(Progress::Updating | Progress::Interrupted))
                }),
                Kind::Updated => installed.is_none_or(|installed| installed == notice.version),
            };
            if holds && newest.get(notice.program.as_str()).is_none_or(|before| {
                compare_versions(&notice.version, &before.version)
                    .then((notice.kind == Kind::Updated).cmp(&(before.kind == Kind::Updated)))
                    .then(notice.at.cmp(&before.at))
                    .is_gt()
            }) {
                newest.insert(&notice.program, notice);
            }
        }
        newest.into_values().collect()
    }

    fn start_progress(&mut self, program: &str) -> bool {
        let Some((id, at)) = self.active(false).into_iter()
            .find(|notice| notice.program == program && notice.kind == Kind::Available)
            .map(|notice| (notice.id.clone(), notice.at)) else { return false; };
        let Some(index) = self.notices.iter().position(|notice| notice.id == id && notice.at == at && !notice.retired) else { return false; };
        for (i, notice) in self.notices.iter_mut().enumerate() {
            if i == index {
                notice.progress = Some(Progress::Updating);
            } else if notice.program == program && matches!(notice.progress, Some(Progress::Updating)) {
                notice.progress = None;
            }
        }
        true
    }
}

/// Where it's kept that the agents update themselves (`true`), under Kuvo's home.
pub const THEMSELVES: &str = "box/agents-update-themselves.json";

/// The box's setting, as Settings › Updates saves it: the agents update themselves.
pub fn agents_update_themselves(home: &Path) -> bool {
    std::fs::read(home.join(THEMSELVES))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        == Some(Value::Bool(true))
}

/// How the coding agents get new versions here, as Settings › Updates says it.
pub fn agent_updates(home: &Path) -> AgentUpdates {
    match (agents_update_themselves(home), EarlyVersions::at(&home.join("agents")).chosen()) {
        (false, _) => AgentUpdates::Asks,
        (true, false) => AgentUpdates::Itself,
        (true, true) => AgentUpdates::Early,
    }
}

/// The same as somebody chose it. Nothing until then: what holds without a choice is nobody's.
pub fn chosen_agent_updates(home: &Path) -> std::io::Result<Option<AgentUpdates>> {
    match std::fs::read(home.join(THEMSELVES)) {
        Ok(bytes) => {
            serde_json::from_slice::<bool>(&bytes).map_err(std::io::Error::other)?;
            Ok(Some(agent_updates(home)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Keeps what was chosen, also where it's what held anyway. Nothing takes a choice back.
pub fn choose_agent_updates(home: &Path, chosen: Option<AgentUpdates>) -> std::io::Result<()> {
    let Some(chosen) = chosen else {
        return match std::fs::remove_file(home.join(THEMSELVES)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    let early = || EarlyVersions::at(&home.join("agents")).choose(chosen == AgentUpdates::Early);
    let themselves = chosen != AgentUpdates::Asks;
    // (Whoever reads between the two finds the one before or the one chosen, never a third.)
    if themselves {
        early()?;
    }
    if !matches!(chosen_agent_updates(home), Ok(Some(now)) if (now != AgentUpdates::Asks) == themselves) {
        std::fs::create_dir_all(home.join("box"))?;
        files::write_atomic(&home.join(THEMSELVES), if themselves { b"true" } else { b"false" })?;
    }
    if themselves { Ok(()) } else { early() }
}

/// What `note` decided: a notice made just now (to be told once), and whether what's served
/// changed.
#[derive(Debug, Default)]
pub struct Decided {
    pub told: Option<Served>,
    pub changed: bool,
}

pub struct UpdateNotices {
    file: PathBuf,
    /// The version checker and the acknowledgement route both change this file.
    change: Plain<()>,
}

impl UpdateNotices {
    /// Kept in the agents' folder, `update-notices.json`.
    pub fn new(agents: &Path) -> Self {
        Self {
            file: agents.join("update-notices.json"),
            change: Plain::default(),
        }
    }

    fn read(&self) -> std::io::Result<Kept> {
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Kept::default()),
            Err(error) => Err(error),
        }
    }

    fn write(&self, kept: &Kept) -> std::io::Result<()> {
        files::write_secret(&self.file, &serde_json::to_vec(kept)?)
    }

    /// An old private-version notice must never update the computer's other
    /// installation. Start its observations from the new source once.
    pub(crate) fn computer_opencode(&self) -> bool {
        let _change = lock(&self.change);
        let Ok(mut kept) = self.read() else { return false; };
        if kept.computer_opencode { return false; }
        kept.computer_opencode = true;
        kept.versions.remove("opencode");
        let before = kept.notices.len();
        kept.notices.retain(|notice| notice.program != "opencode");
        self.write(&kept).is_ok() && before != kept.notices.len()
    }

    /// A program removed from PATH cannot have an active update offer.
    pub(crate) fn absent(&self, program: &str) -> bool {
        let _change = lock(&self.change);
        let Ok(mut kept) = self.read() else { return false; };
        let observed = kept.versions.remove(program).is_some();
        let before = kept.notices.len();
        kept.notices.retain(|notice| notice.program != program);
        let removed = before != kept.notices.len();
        if observed || removed {
            self.write(&kept).is_ok() && removed
        } else { false }
    }

    /// `now` as just read, with the agents updating themselves (`automatic`) or not.
    pub fn note(&self, now: ProgramNow, automatic: bool) -> Decided {
        self.note_running(now, automatic, false)
    }

    pub(crate) fn note_running(&self, now: ProgramNow, automatic: bool, running: bool) -> Decided {
        let _change = lock(&self.change);
        let Some(installed) = now.maintenance.installed.clone() else {
            return Decided::default();
        };
        let Ok(mut kept) = self.read() else {
            // Do not overwrite a store that couldn't be read, including its seen IDs.
            return Decided::default();
        };
        let before = serde_json::to_value(&kept).ok();
        kept.automatic = automatic;
        let was = kept
            .versions
            .get(&now.program)
            .and_then(Value::as_str)
            .map(str::to_owned);
        kept.versions
            .insert(now.program.clone(), Value::String(installed.clone()));
        let mine = |notice: &Notice| notice.program == now.program;
        // COMPAT(2027-03-11): Resolve the cause separately from acknowledging its news. Legacy seen IDs
        // are remembered so their old acknowledgement survives a rollback.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        for notice in kept.notices.iter_mut().filter(|notice| mine(notice)) {
            notice.retired |= match notice.kind {
                Kind::Available => {
                    if matches!(notice.progress, Some(Progress::Interrupted)) && installed == notice.version {
                        notice.kind = Kind::Updated;
                        notice.progress = Some(Progress::Updated);
                        false
                    } else {
                        if matches!(notice.progress, Some(Progress::Interrupted)) {
                            notice.progress = Some(Progress::Failed { message: "The update was interrupted. Try again.".into() });
                        }
                        !compare_versions(&installed, &notice.version).is_lt()
                            && !matches!(notice.progress, Some(Progress::Updating))
                    }
                },
                Kind::Updated => notice.version != installed,
            };
        }
        let made = |kind: Kind, version: &str, from: &str| Notice {
            id: format!("{}-{}-{version}", now.program, kind.name()),
            program: now.program.clone(),
            name: now.name.clone(),
            kind,
            version: version.to_owned(),
            from: Some(from.to_owned()),
            at: now_ms(),
            provider: Some(now.provider.clone()),
            updates: Some(now.updates),
            shown: now.maintenance.shown.clone(),
            seen: false,
            retired: false,
            progress: None,
        };
        let mut new = None;
        let latest = now.maintenance.latest.as_deref();
        if automatic {
            // It updates itself: available updates are hidden while that setting is on.
            // Older readers only understand seen, so don't offer them there either.
            for notice in kept.notices.iter_mut().filter(|notice| mine(notice)) {
                if notice.kind == Kind::Available {
                    notice.seen = true;
                }
            }
            if let Some(was) = &was
                && compare_versions(&installed, was).is_gt()
                && !kept.notices.iter().any(|notice| {
                    mine(notice) && notice.kind == Kind::Updated && notice.version == installed
                })
            {
                new = Some(made(Kind::Updated, &installed, was));
            }
        } else if let Some(latest) = latest
            && compare_versions(&installed, latest).is_lt()
        {
            // A newer one than an earlier notice's replaces it; the same one is never raised twice.
            for notice in kept.notices.iter_mut().filter(|notice| mine(notice)) {
                if compare_versions(&notice.version, latest).is_lt() {
                    notice.retired = true;
                }
            }
            if !kept.notices.iter().any(|notice| {
                mine(notice) && notice.kind == Kind::Available && notice.version == latest
            }) {
                new = Some(made(Kind::Available, latest, &installed));
            }
        }
        if let Some(notice) = &mut new {
            if notice.kind == Kind::Available && running {
                notice.progress = Some(Progress::Updating);
            }
            kept.notices.push(notice.clone());
        }
        if running {
            kept.start_progress(&now.program);
        }
        for notice in kept
            .notices
            .iter_mut()
            .filter(|notice| mine(notice) && !notice.retired)
        {
            notice.name = now.name.clone();
            notice.provider = Some(now.provider.clone());
            notice.updates = Some(now.updates);
            notice.shown = now.maintenance.shown.clone();
            if notice.kind == Kind::Available && !matches!(notice.progress, Some(Progress::Updating | Progress::Interrupted)) {
                notice.from = Some(installed.clone());
            }
        }
        // COMPAT(2027-03-11): Retain only the legacy seen IDs after resolution. Unseen resolved records
        // can be dropped; keeping them forever would suppress a legitimate later rollback.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        kept.notices.retain(|notice| !notice.retired || notice.seen || matches!(notice.progress, Some(Progress::Updating)));
        let changed = serde_json::to_value(&kept).ok() != before;
        // (Not kept, so not told: it's decided again the next time it's read.)
        if changed && self.write(&kept).is_err() {
            return Decided::default();
        }
        Decided {
            told: new.as_ref().map(|notice| self.served(notice)),
            changed: new.is_some() || changed,
        }
    }

    /// COMPAT(2027-03-11): The legacy updater endpoint lists only unread notices.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn list(&self) -> Vec<Served> {
        self.bell_list()
            .into_iter()
            .filter(|notice| !notice.seen)
            .collect()
    }

    /// The bell keeps seen notices too, as long as their cause still holds.
    pub fn bell_list(&self) -> Vec<Served> {
        let kept = self.read().unwrap_or_default();
        let automatic = self.automatic();
        let mut notices = kept.active(automatic);
        notices.sort_by_key(|notice| std::cmp::Reverse(notice.at));
        notices
            .into_iter()
            .map(|notice| self.served(notice))
            .collect()
    }

    fn automatic(&self) -> bool {
        self.file
            .parent()
            .and_then(Path::parent)
            .is_some_and(agents_update_themselves)
    }

    /// The updater's start/finish callback. The row retains its ID and seen/dismissal
    /// state as the attempt changes. An independently installed version still retires it.
    pub(crate) fn progress(&self, program: &str, result: Option<&UpdateResult>) -> bool {
        let _change = lock(&self.change);
        let Ok(mut kept) = self.read() else { return false; };
        let automatic = self.automatic();
        if let Some(result) = result {
            let Some(notice) = kept.notices.iter_mut().find(|notice| {
                notice.program == program && matches!(notice.progress, Some(Progress::Updating))
            }) else { return false; };
            if result.message.is_none() && let Some(version) = &result.version
                && !compare_versions(version, &notice.version).is_lt()
            {
                kept.versions.insert(program.to_owned(), Value::String(version.clone()));
                notice.kind = Kind::Updated;
                if notice.version != *version || automatic {
                    notice.id = format!("{program}-updated-{version}");
                    notice.version = version.clone();
                }
                // (Nobody pressed for it: news of its own, also where the offer was seen.)
                if automatic {
                    notice.seen = false;
                    notice.at = now_ms();
                }
                notice.progress = Some(Progress::Updated);
            } else if result.updated && result.message.is_none() && let Some(version) = &result.version {
                // A newer release was discovered while the previous one was installing.
                // The newer offer stays actionable instead of reporting a false failure.
                kept.versions.insert(program.to_owned(), Value::String(version.clone()));
                notice.from = Some(version.clone());
                notice.progress = None;
            } else if result.target.as_deref().is_some_and(|target| compare_versions(target, &notice.version).is_lt()) {
                // The failed attempt was for a superseded version, not this offer.
                notice.progress = None;
            } else {
                notice.progress = Some(Progress::Failed {
                    message: match result.message.as_deref() {
                        Some(message @ ("The downloaded agent did not report the expected version."
                            | "The agent release doesn't match its registry metadata."
                            | "The agent release has no executable.")) => message.into(),
                        _ => "The update could not be installed. Look in Settings › Updates.".into(),
                    },
                });
            }
        } else {
            if !kept.start_progress(program) {
                return false;
            }
        }
        self.write(&kept).is_ok()
    }

    /// No updater from a stopped resident can still report progress to this one.
    pub(crate) fn recover_interrupted(&self) -> bool {
        let _change = lock(&self.change);
        let Ok(mut kept) = self.read() else { return false; };
        let mut changed = false;
        for notice in &mut kept.notices {
            if matches!(notice.progress, Some(Progress::Updating)) {
                notice.progress = Some(Progress::Interrupted);
                changed = true;
            }
        }
        changed && self.write(&kept).is_ok()
    }

    /// An update of `program` was cut short, and how it left the program isn't known yet.
    pub(crate) fn interrupted(&self, program: &str) -> bool {
        self.read().is_ok_and(|kept| {
            kept.notices.iter().any(|notice| notice.program == program && matches!(notice.progress, Some(Progress::Interrupted)))
        })
    }

    /// Acknowledge the news, without dismissing the corresponding bell notice.
    pub fn seen(&self, id: &str) -> std::io::Result<bool> {
        let _change = lock(&self.change);
        let mut kept = self.read()?;
        let mut changed = false;
        for notice in kept.notices.iter_mut().filter(|each| each.id == id && !each.seen) {
            notice.seen = true;
            changed = true;
        }
        if changed {
            self.write(&kept)?;
        }
        Ok(changed)
    }

    fn served(&self, notice: &Notice) -> Served {
        let name = &notice.name;
        let provider = notice.provider.clone().unwrap_or_else(|| {
            crate::accounts::AgentKind::ALL
                .iter()
                .find(|kind| kind.name() == notice.program)
                .map_or_else(|| notice.program.clone(), |kind| kind.provider().into())
        });
        let mut served = Served {
            id: notice.id.clone(),
            program: notice.program.clone(),
            provider,
            kind: notice.kind,
            version: notice.version.clone(),
            title: format!("{name} {} is available", notice.version),
            body: String::new(),
            at: notice.at,
            seen: notice.seen,
            from: notice.from.clone(),
            action: None,
            progress: notice.progress.clone(),
        };
        if notice.kind == Kind::Updated {
            // (Its title says the version it has now; the one it had isn't said, so its row's
            // second line stays short.)
            served.title = format!("{name} updated to {}", notice.version);
            return served;
        }
        // (Nor the version it has while one's waiting: the title says the new one.)
        if matches!(notice.progress, Some(Progress::Updating)) {
            return served;
        }
        if notice.updates == Some(true) {
            served.action = Some(Action {
                id: "update",
                label: "Update",
            });
            return served;
        }
        // A notice from an older build did not keep its updater metadata. Don't give
        // misleading manual-update advice until that program is read again.
        if notice.updates.is_none() {
            return served;
        }
        let how = match notice.shown.as_deref() {
            Some(shown) => format!("Update it with “{shown}”."),
            None => format!("Update {name} the way you installed it."),
        };
        served.body = how;
        served
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codex(installed: &str, latest: &str) -> ProgramNow {
        ProgramNow {
            program: "codex".into(),
            name: "Codex".into(),
            provider: "codex-cli".into(),
            maintenance: Maintenance { installed: Some(installed.into()), latest: Some(latest.into()), ..Maintenance::default() },
            updates: true,
        }
    }

    #[test]
    fn the_terminal_install_does_not_inherit_private_version_notices() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("agents");
        let notices = UpdateNotices::new(&folder);
        let mut old = ProgramNow {
            program: "opencode".into(),
            name: "OpenCode".into(),
            provider: "opencode-agent".into(),
            maintenance: Maintenance {
                installed: Some("2.2.6".into()),
                latest: Some("2.4.4".into()),
                shown: Some("Update OpenCode".into()),
                ..Maintenance::default()
            },
            updates: true,
        };
        notices.note(old.clone(), false);
        notices.note(codex("1.0.0", "2.0.0"), false);
        assert_eq!(notices.bell_list().len(), 2);
        assert!(notices.computer_opencode());
        assert_eq!(notices.bell_list().iter().map(|notice| notice.program.as_str()).collect::<Vec<_>>(), ["codex"]);
        old.maintenance.shown = Some("opencode upgrade".into());
        notices.note(old, false);
        let reopened = UpdateNotices::new(&folder);
        assert!(!reopened.computer_opencode(), "The transition occurs once, not on every restart.");
        assert_eq!(reopened.bell_list().len(), 2);
        assert!(reopened.absent("opencode"));
        assert_eq!(reopened.bell_list().iter().map(|notice| notice.program.as_str()).collect::<Vec<_>>(), ["codex"]);
    }

    #[test]
    fn how_agents_are_updated_is_one_choice_of_three() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(agent_updates(home.path()), AgentUpdates::Asks);
        assert_eq!(chosen_agent_updates(home.path()).unwrap(), None, "nobody chose it");
        for chosen in [AgentUpdates::Asks, AgentUpdates::Early, AgentUpdates::Asks, AgentUpdates::Itself, AgentUpdates::Early, AgentUpdates::Itself] {
            choose_agent_updates(home.path(), Some(chosen)).unwrap();
            assert_eq!(agent_updates(home.path()), chosen);
            assert_eq!(chosen_agent_updates(home.path()).unwrap(), Some(chosen));
            assert_eq!(agents_update_themselves(home.path()), chosen != AgentUpdates::Asks);
            assert_eq!(EarlyVersions::at(&home.path().join("agents")).has(crate::accounts::AgentKind::Codex), chosen == AgentUpdates::Early);
        }
        choose_agent_updates(home.path(), None).unwrap();
        assert_eq!((chosen_agent_updates(home.path()).unwrap(), agent_updates(home.path())), (None, AgentUpdates::Asks));
    }

    /// An update run from Kuvo keeps one row (#5534): available, updating, then "Codex updated to
    /// 0.174.0" with nothing under it, never "You have 0.174.0" repeating its title.
    #[test]
    fn an_update_run_from_kuvo_ends_in_its_title_alone() {
        let home = tempfile::tempdir().unwrap();
        let notices = UpdateNotices::new(&home.path().join("agents"));
        notices.note(codex("0.173.0", "0.174.0"), false);
        let offered = notices.bell_list();
        assert_eq!((offered[0].title.as_str(), offered[0].body.as_str()), ("Codex 0.174.0 is available", ""), "the title says the new version; the old one isn't said");
        assert!(notices.progress("codex", None));
        assert_eq!(notices.bell_list()[0].progress, Some(Progress::Updating));
        let done = UpdateResult { updated: true, target: Some("0.174.0".into()), version: Some("0.174.0".into()), message: None, reason: None };
        assert!(notices.progress("codex", Some(&done)));
        let updated = notices.bell_list();
        assert_eq!(updated.len(), 1);
        assert_eq!((updated[0].id.as_str(), updated[0].kind), (offered[0].id.as_str(), Kind::Updated));
        assert_eq!((updated[0].title.as_str(), updated[0].body.as_str()), ("Codex updated to 0.174.0", ""));
        assert_eq!(updated[0].progress, Some(Progress::Updated));
    }

    /// One the agent did on its own says only what it has now, in its title, as one run from Kuvo does.
    #[test]
    fn an_agent_that_updated_itself_says_only_what_it_has_now() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        std::fs::write(home.path().join("box/agents-update-themselves.json"), "true").unwrap();
        let notices = UpdateNotices::new(&home.path().join("agents"));
        notices.note(codex("0.173.0", "0.173.0"), true);
        notices.note(codex("0.174.0", "0.174.0"), true);
        let updated = notices.bell_list();
        assert_eq!((updated[0].title.as_str(), updated[0].body.as_str()), ("Codex updated to 0.174.0", ""));
    }
}
