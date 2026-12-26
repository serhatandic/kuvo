//! Where new projects go on this box (PROTOCOL.md, "Work"): a folder you pick once per computer,
//! kept in its settings as `projectsFolder`; none until you pick one. And Keep This Mac Awake:
//! a Mac's box keeps its Mac from falling asleep by itself while agents work there, as its setting
//! says (`keepsAwake`, on unless you turn it off).

use kuvo_os::timer_fires::{self, Timer};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_store::settings_store::{self, WORK};
use serde_json::{Map, Value, json};

/// What's said when `keepsAwake` isn't true or false.
pub const KEEPS_AWAKE_REFUSED: &str =
    "Say whether to keep this Mac awake while agents work: keepsAwake, true or false.";
const CHANGED_SINCE: &str = "It changed since you read it.";

/// This box's work settings, and whether it keeps its Mac awake itself.
#[derive(Clone)]
pub struct WorkSettings {
    home: PathBuf,
    account: PathBuf,
    is_mac: bool,
    /// Whether this box keeps its Mac awake while agents work (a Mac's, on macOS).
    pub keeps_mac_awake: bool,
    awake_file: PathBuf,
}

fn is_folder(folder: &Path) -> bool {
    folder.is_dir()
}

/// The folder new projects go in, as `kept` has it.
fn folder_in(kept: &Map<String, Value>) -> Option<PathBuf> {
    let folder = PathBuf::from(kept.get("projectsFolder")?.as_str()?);
    (folder.is_absolute() && is_folder(&folder)).then_some(folder)
}

fn is_on(kept: &Map<String, Value>, name: &str) -> bool {
    kept.get(name) != Some(&Value::Bool(false))
}

fn unread(_: io::Error) -> (u16, String) {
    (500, "Where new projects go and whether agents keep this computer awake can’t be read here, so Kuvo leaves it alone.".into())
}

impl WorkSettings {
    pub fn new(home: &Path, account: &Path, is_mac: bool) -> Self {
        Self {
            home: home.to_owned(),
            account: account.to_owned(),
            is_mac,
            keeps_mac_awake: is_mac && cfg!(target_os = "macos"),
            awake_file: home.join("run/work-awake.json"),
        }
    }

    /// (One that can't be read is never taken for nothing chosen.)
    fn kept(&self) -> io::Result<Map<String, Value>> {
        settings_store::read(&self.home, WORK).inspect_err(|error| eprintln!("Kuvo could not read this computer's work settings: {error}"))
    }

    /// Whether this computer is a Mac.
    pub fn is_mac(&self) -> bool {
        self.is_mac
    }

    /// Your home folder here.
    pub fn account(&self) -> &Path {
        &self.account
    }

    /// This computer in a sentence: "this Mac" or "this machine".
    pub fn here(&self) -> &'static str {
        if self.is_mac {
            "this Mac"
        } else {
            "this machine"
        }
    }

    /// The folder new projects go in here, or none until you pick one (or once it's gone); why,
    /// where that can't be read.
    pub fn projects_folder(&self) -> Result<Option<PathBuf>, (u16, String)> {
        Ok(folder_in(&self.kept().map_err(unread)?))
    }

    /// The folder to offer when none is picked, if there's one.
    pub fn suggested(&self) -> Option<PathBuf> {
        ["Developer", "Projects", "projects", "dev", "code"]
            .iter()
            .map(|name| self.account.join(name))
            .find(|folder| is_folder(folder))
    }

    /// The folder to offer: that one, or `~/Projects`, made once you allow it.
    pub fn offered(&self) -> PathBuf {
        self.suggested().unwrap_or_else(|| self.account.join("Projects"))
    }

    pub(super) fn follow_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(path) = self.kept().unwrap_or_default().get("projectsFolder").and_then(Value::as_str).map(PathBuf::from)
            && path.is_absolute() { paths.push(path); }
        paths.extend(["Developer", "Projects", "projects", "dev", "code"].map(|name| self.account.join(name)));
        paths
    }

    /// `given` (written with `~` or in full) as a projects folder, or why it can't be one.
    pub fn folder_given(&self, given: &Value) -> Result<PathBuf, String> {
        let Some(given) = given
            .as_str()
            .map(str::trim)
            .filter(|given| !given.is_empty())
        else {
            return Err("Say which folder (projectsFolder), as a full path.".into());
        };
        let written = match given.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                format!("{}{rest}", self.account.display())
            }
            _ => given.to_owned(),
        };
        let written = PathBuf::from(written);
        if !written.is_absolute() {
            return Err("Give a full path to the folder.".into());
        }
        let folder = normalized(&written);
        if !is_folder(&folder) {
            return Err(format!("There's no folder at {given}."));
        }
        Ok(folder)
    }

    /// One change at a time, from any of this box's processes; `was`, only while the fields named
    /// are still as they were read.
    fn write(
        &self,
        change: Map<String, Value>,
        was: Option<&Map<String, Value>>,
    ) -> Result<(), (u16, String)> {
        // (Whether that folder is there is asked before, as nothing else is read meanwhile: it can
        // be on a disk that doesn't answer.)
        let shown = was.map(|_| self.kept()).transpose().map_err(unread)?.unwrap_or_default();
        let folder = json!(folder_in(&shown).map(|folder| folder.display().to_string()));
        let changed = settings_store::change(&self.home, WORK, |kept| {
            if let Some(was) = was {
                let now = |key: &str| match key {
                    "projectsFolder" if kept.get(key) != shown.get(key) => json!("changed meanwhile"),
                    "projectsFolder" => folder.clone(),
                    key => json!(is_on(kept, key)),
                };
                if change.keys().any(|key| was.get(key) != Some(&now(key))) {
                    return Ok(false);
                }
            }
            kept.extend(change);
            Ok(true)
        });
        match changed {
            Ok(true) => Ok(()),
            Ok(false) => Err((409, CHANGED_SINCE.into())),
            Err(error) => Err((500, error.to_string())),
        }
    }

    /// The settings as clients read them: Keep This Mac Awake is on unless you turned it off, and
    /// so is staying awake on battery too (a laptop's).
    pub fn shown(&self) -> Result<Value, (u16, String)> {
        let kept = self.kept().map_err(unread)?;
        let folder = folder_in(&kept);
        let mut shown =
            json!({ "projectsFolder": folder.as_ref().map(|folder| folder.display().to_string()) });
        if folder.is_none()
            && let Some(suggested) = self.suggested()
        {
            shown["suggested"] = json!(suggested.display().to_string());
        }
        if self.keeps_mac_awake {
            shown["keepsAwake"] = json!(is_on(&kept, "keepsAwake"));
            shown["awakeNow"] = json!(self.awake_now());
            // (Said only for a Mac with a battery.)
            if power::source().is_some_and(|source| source.battery) {
                shown["awakeOnBattery"] = json!(is_on(&kept, "awakeOnBattery"));
            }
        }
        Ok(shown)
    }

    /// `PATCH kuvo/work/settings`.
    pub fn change(&self, given: &Value) -> Result<Value, (u16, String)> {
        self.keep(given)?;
        self.shown()
    }

    /// All of `given` is checked before any is kept. (What's shown asks disks, which may not answer.)
    pub fn keep(&self, given: &Value) -> Result<(), (u16, String)> {
        let given = given.as_object().cloned().unwrap_or_default();
        let battery = self.keeps_mac_awake && given.contains_key("awakeOnBattery");
        let awake = self.keeps_mac_awake && given.contains_key("keepsAwake");
        if !given.contains_key("projectsFolder") && !awake && !battery {
            return Err((
                400,
                if self.keeps_mac_awake {
                    "Send {projectsFolder}: a full path, or null; or {keepsAwake}: true or false."
                } else {
                    "Send {projectsFolder}: a full path, or null."
                }
                .into(),
            ));
        }
        let mut change = Map::new();
        if awake {
            let Some(on) = given["keepsAwake"].as_bool() else {
                return Err((400, KEEPS_AWAKE_REFUSED.into()));
            };
            change.insert("keepsAwake".into(), json!(on));
        }
        if battery {
            let Some(on) = given["awakeOnBattery"].as_bool() else {
                return Err((400, "Say whether to stay awake on battery too: awakeOnBattery, true or false.".into()));
            };
            change.insert("awakeOnBattery".into(), json!(on));
        }
        if let Some(folder) = given.get("projectsFolder") {
            let folder = match folder {
                Value::Null => Value::Null,
                given => json!(
                    self.folder_given(given)
                        .map_err(|refused| (400, refused))?
                        .display()
                        .to_string()
                ),
            };
            change.insert("projectsFolder".into(), folder);
        }
        match given.get("was") {
            None => self.write(change, None),
            Some(Value::Object(was)) => self.write(change, Some(was)),
            Some(_) => Err((400, "Send was as the fields you read.".into())),
        }
    }

    /// Whether the Mac is held awake for agents' work now, by whichever process holds it.
    pub fn awake_now(&self) -> bool {
        let said: Value = kuvo_store::files::text_of(&self.awake_file)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let running = |pid: &Value| {
            pid.as_u64()
                .filter(|pid| *pid > 1)
                .and_then(|pid| u32::try_from(pid).ok())
                .is_some_and(|pid| {
                    !matches!(kuvo_os::process::ProcessIdentity::read(pid), Ok(None))
                })
        };
        running(&said["by"]) && running(&said["hold"])
    }

    /// Held while the setting is on and the local session list reports work. Only on a Mac.
    pub fn keep_awake(
        &self,
        mut sessions: kuvo_engine::LocalSessions,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if !self.keeps_mac_awake {
            return None;
        }
        let settings = self.clone();
        Some(tokio::spawn(async move {
            let mut held: Option<tokio::process::Child> = None;
            let mut noted = String::new();
            let mut chosen = settings_store::changes(&settings.home, &[WORK]);
            loop {
                if let Some(child) = held.as_mut()
                    && child.try_wait().ok().flatten().is_some()
                {
                    held = None;
                }
                let working = !sessions.activity().is_empty();
                // (On battery, only where it's to stay awake on battery too: looked at again each minute.)
                // (Not read, it stays as it is.)
                let (keeps, battery_too) = settings.kept().map_or((held.is_some(), true), |kept| (is_on(&kept, "keepsAwake"), is_on(&kept, "awakeOnBattery")));
                let plugged_only = working && keeps && !battery_too;
                let on_battery = if plugged_only { power::source().map(|source| source.on_battery) } else { None };
                let wanted = awake_wanted(keeps, working, battery_too, on_battery);
                if wanted && held.is_none() {
                    held = tokio::process::Command::new("/usr/bin/caffeinate")
                        .args(["-i", "-w", &std::process::id().to_string()])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .kill_on_drop(true)
                        .spawn()
                        .ok();
                } else if !wanted && let Some(mut child) = held.take() {
                    let _ = child.kill().await;
                }
                let now = json!({ "by": std::process::id(), "hold": held.as_ref().and_then(tokio::process::Child::id) }).to_string();
                if (now != noted || !settings.awake_file.exists())
                    && kuvo_store::files::write_secret(&settings.awake_file, now.as_bytes()).is_ok()
                {
                    noted = now;
                }
                let retry = wanted && held.is_none();
                let pause = if retry { Duration::from_secs(10) } else { Duration::from_secs(60) };
                tokio::select! {
                    changed = sessions.changed_beyond_moments() => if !changed { return; },
                    _ = chosen.changed() => {},
                    _ = async { match &mut held {
                        Some(child) => { let _ = child.wait().await; },
                        None => std::future::pending().await,
                    } } => { held = None; },
                    _ = timer_fires::sleep(Timer::WorkKeepAwake, pause), if retry || plugged_only => {},
                }
            }
        }))
    }
}

/// Whether the Mac is held awake: the setting on and agents at work, and, on battery, only where
/// it's to stay awake on battery too (a power source not known counts as plugged in).
fn awake_wanted(keeps_awake: bool, working: bool, on_battery_too: bool, on_battery: Option<bool>) -> bool {
    keeps_awake && working && (on_battery_too || on_battery != Some(true))
}

/// The Mac's power, as `pmset` says it.
mod power {
    pub struct Source {
        /// It has a battery (a laptop).
        pub battery: bool,
        /// It runs on that battery now.
        pub on_battery: bool,
    }

    pub fn source() -> Option<Source> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let output = std::process::Command::new("/usr/bin/pmset").args(["-g", "batt"]).output().ok()?;
        output.status.success().then(|| read(&String::from_utf8_lossy(&output.stdout)))
    }

    pub(super) fn read(said: &str) -> Source {
        Source { battery: said.contains("InternalBattery"), on_battery: said.contains("'Battery Power'") }
    }
}

/// A path with `.` and `..` worked out, as `path.resolve` does.
pub(super) fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod awake_tests {
    use super::*;

    #[test]
    fn on_battery_it_stays_awake_only_where_its_to_on_battery_too() {
        assert!(awake_wanted(true, true, true, Some(true)));
        assert!(!awake_wanted(true, true, false, Some(true)));
        assert!(awake_wanted(true, true, false, Some(false)));
        // (A power source not known counts as plugged in.)
        assert!(awake_wanted(true, true, false, None));
        assert!(!awake_wanted(false, true, true, Some(false)));
        assert!(!awake_wanted(true, false, true, Some(false)));
    }

    #[test]
    fn pmset_says_whether_theres_a_battery_and_whether_it_runs_on_it() {
        let laptop = power::read("Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t81%; discharging; 5:12 remaining present: true\n");
        assert!(laptop.battery && laptop.on_battery);
        let plugged = power::read("Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n");
        assert!(plugged.battery && !plugged.on_battery);
        let desktop = power::read("Now drawing from 'AC Power'\n");
        assert!(!desktop.battery && !desktop.on_battery);
    }
}
