//! The coding agents' update notices: with "Update coding agents automatically" off, "Codex
//! 0.161.0 is available" as soon as the box knows of a newer version than the one installed (with
//! Update where Kuvo Code can update it); with it on, "Codex updated to 0.161.0" once the version
//! moved on. One per program and version, kept in `agents/update-notices.json` across restarts:
//! served in the bell until it no longer holds or is dismissed there. Seen and retired are distinct
//! so acknowledging a version does not remove its available action. The box decides and words
//! them; clients draw them.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex as Plain,
};

use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Maintenance, compare_versions, lock, now_ms};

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

/// A notice as it's kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Notice {
    /// `<program>-<kind>-<version>`: the same notice whenever it's decided again.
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
}

impl Kept {
    fn active(&self) -> Vec<&Notice> {
        // Older stores retained acknowledged IDs even after the cause went away.
        // Recheck their last known version and any superseding available notice.
        let mut newest = BTreeMap::<&str, &str>::new();
        for notice in &self.notices {
            if notice.kind == Kind::Available && !notice.retired {
                let version = newest.entry(&notice.program).or_insert(&notice.version);
                if compare_versions(version, &notice.version).is_lt() {
                    *version = &notice.version;
                }
            }
        }
        self.notices
            .iter()
            .filter(|notice| {
                if notice.retired {
                    return false;
                }
                let installed = self.versions.get(&notice.program).and_then(Value::as_str);
                match notice.kind {
                    Kind::Available => {
                        installed.is_none_or(|installed| {
                            compare_versions(installed, &notice.version).is_lt()
                        }) && newest
                            .get(notice.program.as_str())
                            .is_some_and(|version| *version == notice.version)
                    }
                    Kind::Updated => installed.is_none_or(|installed| installed == notice.version),
                }
            })
            .collect()
    }
}

/// The box's setting, as Settings › Computer saves it: the agents update themselves.
pub fn agents_update_themselves(home: &Path) -> bool {
    std::fs::read(home.join("box/agents-update-themselves.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        == Some(Value::Bool(true))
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

    /// `now` as just read, with the agents updating themselves (`automatic`) or not.
    pub fn note(&self, now: ProgramNow, automatic: bool) -> Decided {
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
        // Resolve the cause separately from acknowledging its news. Legacy seen IDs
        // are remembered so their old acknowledgement survives a rollback.
        for notice in kept.notices.iter_mut().filter(|notice| mine(notice)) {
            notice.retired |= match notice.kind {
                Kind::Available => !compare_versions(&installed, &notice.version).is_lt(),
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
                if notice.kind == Kind::Available
                    && compare_versions(&notice.version, latest).is_lt()
                {
                    notice.retired = true;
                }
            }
            if !kept.notices.iter().any(|notice| {
                mine(notice) && notice.kind == Kind::Available && notice.version == latest
            }) {
                new = Some(made(Kind::Available, latest, &installed));
            }
        }
        if let Some(notice) = &new {
            kept.notices.push(notice.clone());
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
            if notice.kind == Kind::Available {
                notice.from = Some(installed.clone());
            }
        }
        // Retain only the legacy seen IDs after resolution. Unseen resolved records
        // can be dropped; keeping them forever would suppress a legitimate later rollback.
        kept.notices.retain(|notice| !notice.retired || notice.seen);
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

    /// The legacy updater endpoint lists only unread notices.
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
        let mut notices = kept.active();
        notices.retain(|notice| !automatic || notice.kind != Kind::Available);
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

    /// A recorded update predating the installer metadata needs one read on startup.
    /// Ordinary installations with no such notice keep their lazy version checks.
    pub(crate) fn needs_metadata(&self) -> BTreeSet<String> {
        if self.automatic() {
            return BTreeSet::new();
        }
        self.read()
            .unwrap_or_default()
            .active()
            .into_iter()
            .filter(|notice| notice.kind == Kind::Available && notice.updates.is_none())
            .map(|notice| notice.program.clone())
            .collect()
    }

    /// Acknowledge the news, without dismissing the corresponding bell notice.
    pub fn seen(&self, id: &str) -> std::io::Result<bool> {
        let _change = lock(&self.change);
        let mut kept = self.read()?;
        let Some(notice) = kept
            .notices
            .iter_mut()
            .find(|each| each.id == id && !each.seen)
        else {
            return Ok(false);
        };
        notice.seen = true;
        self.write(&kept)?;
        Ok(true)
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
        };
        if notice.kind == Kind::Updated {
            served.title = format!("{name} updated to {}", notice.version);
            served.body = match &notice.from {
                Some(from) => format!("It was {from}."),
                None => String::new(),
            };
            return served;
        }
        let installed = notice.from.as_deref();
        let have = installed
            .map(|installed| format!("You have {installed}."))
            .unwrap_or_default();
        if notice.updates == Some(true) {
            served.body = have;
            served.action = Some(Action {
                id: "update",
                label: "Update",
            });
            return served;
        }
        // A notice from an older build did not keep its updater metadata. Don't give
        // misleading manual-update advice until that program is read again.
        if notice.updates.is_none() {
            served.body = have;
            return served;
        }
        let how = match notice.shown.as_deref() {
            Some(shown) => format!("Update it with “{shown}”."),
            None => format!("Update {name} the way you installed it."),
        };
        served.body = [have, how]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        served
    }
}
